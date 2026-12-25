#!/usr/bin/env python3
"""Generate and audit the validator's observation contracts with a fail-closed Rust syntax recognizer.

The audit checks declared collection consumption, typed-accessor bypasses and register drift.
It deliberately does not certify the semantic truth of a declaration; fixtures do that.
"""
from pathlib import Path, PurePosixPath
import argparse, atexit, errno, hashlib, json, os, re, shutil, socket, stat, subprocess, sys, tempfile, time
from contextlib import ExitStack
from functools import lru_cache, wraps
from collections import Counter, deque

FIELDS = {
    'comment_defs','comment_refs','comment_para_ids','docpr','bookmarks','revisions',
    'footnote_refs','endnote_refs','footnote_defs','endnote_defs','header_refs','footer_refs','style_refs','num_ids',
    'listings','special_notes','content_parts','content_part_exemptions','ink_content_parts',
    'refs','entries','rels','content_types', 'note_listings',
}
BASE_FIELDS = frozenset(FIELDS)
EXCLUDED_TABLE_POLICY_SOURCES = frozenset({
    'model.rs',
    'reserved.rs',
    'contracts_generated.rs',
})
EXCLUDED_TEST_SOURCES = frozenset({
    'contract_tests.rs',
    'glossary_descendant_tests.rs',
    'glossary_tests.rs',
    'model_tests.rs',
    'resolution_tests.rs',
    'zip_name_tests.rs',
})
EXCLUDED_SOURCES = EXCLUDED_TABLE_POLICY_SOURCES | EXCLUDED_TEST_SOURCES
ACCESSORS = {'prefix','is_complete','project','into_complete_set','missing','append','retain_budget','push_bounded','invalidate'}
# Input here is the recognizer's canonical Rust token stream, with literals masked.
# Non-ASCII token characters are identifier characters; Python's \w omits Rust XID
# continuations (combining marks) and some XID starts. Never split such an identifier.
IDENT_CHAR = r'[\w\x80-\U0010ffff]'
IDENT = IDENT_CHAR + '+'
IDENT_START = r'(?<![\w\x80-\U0010ffff])'
IDENT_END = r'(?![\w\x80-\U0010ffff])'
MEMBERSHIP = IDENT_START + r'((?:' + IDENT + r'\s*\.\s*)*' + IDENT + r')\s*\.\s*contains(?:_key)?\s*\('



def cache_large_text(function):
    cached = lru_cache(maxsize=256)(function)
    @wraps(function)
    def call(text):
        return cached(text) if len(text) >= 4096 else function(text)
    return call


@cache_large_text
def mask(text):
    """Blank Rust comments and literals, preserving all byte offsets and newlines."""
    pattern = r'//[^\n]*|/\*|r(#+)?"[\s\S]*?"\1|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])\''
    # Raw strings need a backreference with an empty group rather than an unmatched optional one.
    pattern = pattern.replace('(#+)?', '(#*)')
    # Rust block comments nest. Stopping at the first */ leaves comment tokens
    # visible, where a semicolon or pipe could split a closure-parameter candidate.
    pieces = []; at = 0
    token = re.compile(pattern)
    while match := token.search(text, at):
        end = match.end()
        if match.group() == '/*':
            depth = 1
            end = len(text)
            for delimiter in re.finditer(r'/\*|\*/', text[match.end():]):
                depth += 1 if delimiter.group() == '/*' else -1
                if depth == 0:
                    end = match.end() + delimiter.end()
                    break
        pieces.extend((text[at:match.start()], blank(text[match.start():end])))
        at = end
    return ''.join(pieces) + text[at:]


def blank(text):
    """Preserve offsets/newlines without a regex replacement for every literal character."""
    if '\n' not in text:
        return ' ' * len(text)
    return '\n'.join(' ' * len(line) for line in text.split('\n'))


def close_brace(code, opening):
    depth = 1
    for match in re.finditer(r'[{}]', code[opening+1:]):
        depth += 1 if match.group() == '{' else -1
        if depth == 0:
            return opening+1+match.start()
    raise ValueError('unbalanced Rust braces in contract audit')


@cache_large_text
def production(text):
    code = mask(text)
    # Exclude inline test modules, but not #[cfg(test)] external mod declarations at the crate root.
    for match in list(re.finditer(r'#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*mod\s+\w+\s*\{', code)):
        end = close_brace(code, match.end()-1)+1
        text = text[:match.start()] + blank(text[match.start():end]) + text[end:]
    return text


def normalized(code):
    """Raw Rust identifiers have the same audit identity as ordinary identifiers."""
    return re.sub(r'\br#(?=[^\W\d])', '', code)


_RECOGNIZER = None
_TIMINGS = False


def file_sha256(path):
    digest=hashlib.sha256()
    with path.open('rb') as source:
        while block := source.read(1024*1024):
            digest.update(block)
    return digest.digest()


def recognizer_artifact(output, manifest):
    # Cargo owns the target/profile/platform layout. Never guess a dependency
    # artifact name, or fall back to a binary left by an earlier build.
    artifacts=set()
    for line in output.splitlines():
        item=json.loads(line)
        target=item.get('target', {})
        if (item.get('reason')=='compiler-artifact'
                and Path(item.get('manifest_path', '')).resolve()==manifest.resolve()
                and target.get('name')=='observation-recognizer'
                and target.get('kind')==['bin']
                and item.get('executable')):
            artifacts.add(Path(item['executable']))
    if len(artifacts)!=1:
        raise ValueError('Cargo did not report exactly one recognizer executable')
    return artifacts.pop()


def recognizer_binary(executable, directory):
    # Workers may republish Cargo's alias during process startup. Launch a
    # private copy instead, verified against a stable read of the fresh alias.
    destination=Path(directory)/executable.name
    deadline=time.monotonic()+2
    while True:
        try:
            expected=file_sha256(executable)
            if os.path.lexists(destination):
                destination.unlink()
            shutil.copy2(executable, destination)
            if file_sha256(destination)==expected==file_sha256(executable):
                return destination
        except FileNotFoundError:
            pass
        if time.monotonic()>=deadline:
            raise ValueError('could not snapshot the freshly built recognizer executable')
        time.sleep(0.01)


def stop_recognizer(process, directory):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
    directory.cleanup()


def recognizer_target_dir():
    env_target = os.environ.get('CARGO_TARGET_DIR')
    if env_target:
        return Path(env_target).resolve()
    return Path(__file__).resolve().parents[3] / 'target/observation-recognizer'


def recognize(sources, *, files=None, dirs=None):
    """Parse every audited token; an unsupported body or grammar node is an error.

    The helper is a standalone, locked build-time tool, never a validator dependency.
    It stays alive for in-memory self-tests so every mutation uses the real parser.
    """
    global _RECOGNIZER
    if _RECOGNIZER is None:
        manifest = Path(__file__).parent / 'recognizer/Cargo.toml'
        target = recognizer_target_dir()
        build_start=time.perf_counter()
        build=subprocess.run(['cargo', 'build', '--locked', '--quiet', '--manifest-path', str(manifest),
                              '--target-dir', str(target), '--message-format=json'],
                             check=True, stdout=subprocess.PIPE, text=True, encoding='utf-8')
        if _TIMINGS: print(f'recognizer build: {time.perf_counter()-build_start:.3f}s', file=sys.stderr)
        executable=recognizer_artifact(build.stdout, manifest)
        directory=tempfile.TemporaryDirectory(prefix='wordcraft-observation-recognizer-')
        try:
            binary=recognizer_binary(executable, directory.name)
            if _TIMINGS: print(f'recognizer artifact: {executable}', file=sys.stderr)
            _RECOGNIZER = subprocess.Popen([str(binary)],
                                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding='utf-8')
        except BaseException:
            directory.cleanup()
            raise
        atexit.register(stop_recognizer, _RECOGNIZER, directory)
    payload = sources if files is None and dirs is None else {
        'sources': sources,
        'files': sorted(files or ()),
        'dirs': sorted(dirs or ()),
    }
    _RECOGNIZER.stdin.write(json.dumps(payload) + '\n')
    _RECOGNIZER.stdin.flush()
    line = _RECOGNIZER.stdout.readline()
    if not line:
        raise ValueError('syntax recognizer terminated without accepting the sources')
    response = json.loads(line)
    if 'error' in response:
        raise ValueError(response['error'])
    return response['ok']


def consumption(code, enum_variants=(), semantic=None):
    if semantic:
        for scalar in semantic.get('scalar_reads', []):
            code = code.replace(scalar, '__scalar_budget')
        for path in sorted(set(semantic.get('scrub_paths', [])), key=len, reverse=True):
            code = code.replace(path, '__audited_accessor')
    # Qualified enum values are expressions, not collection types. Infer these
    # identities from recognized enum definitions instead of naming source exceptions.
    type_code = code
    for variant in enum_variants:
        if variant.rsplit('::', 1)[-1] not in {'Observed','CompleteSet','Vec','HashSet','HashMap','BTreeSet','BTreeMap'}:
            continue
        path = r'\s*::\s*'.join(map(re.escape, variant.split('::')))
        type_code = re.sub(IDENT_START + path + IDENT_END, '', type_code)
    fields = ['field.'+m.group(1) for m in re.finditer(r'\.\s*(' + IDENT + r')',code) if m.group(1) in FIELDS]
    methods = ['access.'+m.group(1) for m in re.finditer(r'\.\s*(' + IDENT + r')\s*(?:\(|::)',code) if m.group(1) in ACCESSORS]
    if semantic is not None and 'accessors' in semantic:
        methods = ['access.'+name for name in semantic['accessors']]
    parsers = ['parser.'+m.group(1) for m in re.finditer(IDENT_START + r'(parse_' + IDENT + r')\s*\(',code)]
    types = ['type.'+m.group() for m in re.finditer(IDENT_START + r'(?:Observed|CompleteSet|Vec|HashSet|HashMap|BTreeSet|BTreeMap)' + IDENT_END, type_code)]
    return [f'{name}*{count}' for name,count in sorted(Counter(fields + methods + parsers + types).items())]


def representation_footprint(header, code, semantic=None):
    private = Counter(re.findall(r'\bobserved_(?:value|status)\b', code))
    membership = Counter(re.sub(r'\s+', '', m.group(1)) for m in re.finditer(MEMBERSHIP, code))
    return sorted(consumption(header+code, semantic=semantic) + [f'repr.{k}*{v}' for k,v in sorted(private.items())]
                  + [f'membership.{k}*{v}' for k,v in sorted(membership.items())])


@cache_large_text
def discovered_fields(text):
    code=normalized(mask(production(text)))
    # The original regex is line-local. Cache unchanged lines across full-file
    # mutations, without retaining arbitrarily large line keys.
    return tuple(field for line in code.split('\n')
                 for field in (cached_field_line(line) if len(line)<=4096 else field_line(line)))


def field_line(line):
    return tuple(re.findall(r'^[ \t]*(?:pub(?:\(crate\))?[ \t]+)?(\w+)[ \t]*:[^\n]*(?:Observed|Vec|HashSet|HashMap|BTreeSet|BTreeMap)',line,re.M))


cached_field_line=lru_cache(maxsize=8192)(field_line)


def discover_fields(sources):
    for name,text in sources.items():
        if name in EXCLUDED_SOURCES: continue
        FIELDS.update(discovered_fields(text))


class PathTree:
    """Known files and directories under src/ used to validate '..' directory traversals."""

    def __init__(self, files=(), dirs=()):
        self.files = frozenset(norm for p in files if (norm := self._norm(p)))
        known_dirs = set()
        for rel in self.files:
            parts = rel.split('/')
            for depth in range(1, len(parts)):
                known_dirs.add('/'.join(parts[:depth]))
        for rel in dirs:
            norm = self._norm(rel)
            if not norm:
                continue
            parts = norm.split('/')
            for depth in range(1, len(parts) + 1):
                known_dirs.add('/'.join(parts[:depth]))
        self.dirs = frozenset(known_dirs)

    @staticmethod
    def _norm(rel):
        return '/'.join(seg for seg in str(rel).split('/') if seg not in ('', '.'))

    def check_dir(self, path, raw_path):
        if path in self.files:
            raise ValueError(f'invalid #[path = {raw_path!r}]: cannot traverse non-directory {path!r}')
        if path not in self.dirs:
            raise ValueError(f'invalid #[path = {raw_path!r}]: cannot traverse missing directory {path!r}')

    def check_not_file(self, path, raw_path):
        if path in self.files:
            raise ValueError(f'invalid #[path = {raw_path!r}]: cannot traverse non-directory {path!r}')


def default_file_ownership(name):
    path = PurePosixPath(name)
    return name in ('lib.rs', 'main.rs') or path.name == 'mod.rs'


def child_file_ownership(target, *, leaf_has_path):
    return leaf_has_path or PurePosixPath(target).name == 'mod.rs'


def file_base_state(name, *, owns_dir=None):
    path = PurePosixPath(name)
    parts = [part for part in path.parent.parts if part not in ('', '.')]
    if owns_dir is None:
        owns_dir = default_file_ownership(name)
    return parts, None if owns_dir else path.stem


def apply_relative_path(parts, raw_path, *, is_file, path_tree=None):
    if not isinstance(raw_path, str):
        raise ValueError(f'invalid #[path]: expected string literal, got {raw_path!r}')
    if '\0' in raw_path:
        raise ValueError(f'invalid #[path = {raw_path!r}]: NUL byte is unsupported')
    if '\\' in raw_path:
        raise ValueError(f"invalid #[path = {raw_path!r}]: use '/' path separators")
    has_drive = len(raw_path) >= 2 and raw_path[0].isascii() and raw_path[0].isalpha() and raw_path[1] == ':'
    if raw_path.startswith('/') or has_drive:
        raise ValueError(f'invalid #[path = {raw_path!r}]: absolute paths are unsupported')
    if is_file and (raw_path == '' or raw_path.endswith('/')):
        raise ValueError(f'invalid #[path = {raw_path!r}]: external module path must name a file, not a directory')
    stack = list(parts)
    last_raw_seg = None
    for seg in raw_path.split('/'):
        if seg == '':
            continue
        last_raw_seg = seg
        if seg == '.':
            if stack and path_tree is not None:
                path_tree.check_not_file('/'.join(stack), raw_path)
            continue
        if seg == '..':
            if not stack:
                raise ValueError(f'invalid #[path = {raw_path!r}]: escapes crate source root')
            traversed = '/'.join(stack)
            if path_tree is None:
                raise ValueError(
                    f"invalid #[path = {raw_path!r}]: cannot verify '..' traversal across {traversed!r} without directory tree"
                )
            path_tree.check_dir(traversed, raw_path)
            stack.pop()
        else:
            if stack and path_tree is not None:
                path_tree.check_not_file('/'.join(stack), raw_path)
            stack.append(seg)
    if is_file and (not stack or last_raw_seg in (None, '.', '..')):
        raise ValueError(f'invalid #[path = {raw_path!r}]: external module path must name a file, not a directory')
    return stack


def parse_module_segments(decl):
    if isinstance(decl, str):
        return ((decl, None),)
    if not isinstance(decl, (list, tuple)) or not decl:
        raise ValueError(f'malformed external module declaration: {decl!r}')
    segments = []
    for entry in decl:
        if isinstance(entry, str):
            segments.append((entry, None))
        elif (
            isinstance(entry, dict)
            and set(entry) == {'name', 'path'}
            and isinstance(entry['name'], str)
            and isinstance(entry['path'], str)
        ):
            segments.append((entry['name'], entry['path']))
        else:
            raise ValueError(f'malformed external module segment: {entry!r}')
    return tuple(segments)


def resolve_module_candidates(name, segments, *, owns_dir=None, path_tree=None):
    parts, unowned_stem = file_base_state(name, owns_dir=owns_dir)
    *inline_segments, (leaf_name, leaf_path) = segments
    for seg_name, seg_path in inline_segments:
        if seg_path is not None:
            parts = apply_relative_path(parts, seg_path, is_file=False, path_tree=path_tree)
            unowned_stem = None
        else:
            if unowned_stem is not None:
                parts.append(unowned_stem)
                unowned_stem = None
            parts.append(seg_name)
    if leaf_path is not None:
        target_parts = apply_relative_path(parts, leaf_path, is_file=True, path_tree=path_tree)
        return ['/'.join(target_parts)]
    if unowned_stem is not None:
        parts.append(unowned_stem)
    base = PurePosixPath(*parts) if parts else PurePosixPath('.')
    return [
        (base / f'{leaf_name}.rs').as_posix(),
        (base / leaf_name / 'mod.rs').as_posix(),
    ]


def module_base_dir(name, inline_path=(), *, owns_dir=None):
    parts, unowned_stem = file_base_state(name, owns_dir=owns_dir)
    if unowned_stem is not None:
        parts.append(unowned_stem)
    parts.extend(inline_path)
    return PurePosixPath(*parts) if parts else PurePosixPath('.')


def module_candidates(name, module, inline_path=(), *, owns_dir=None):
    segments = tuple((seg, None) for seg in inline_path) + ((module, None),)
    return resolve_module_candidates(name, segments, owns_dir=owns_dir)


def resolve_external_module(name, decl, sources, allowed_targets, errors, *, allow_path=False, owns_dir=None, path_tree=None):
    try:
        segments = parse_module_segments(decl)
    except ValueError as err:
        errors.append(f'{name}: {err}')
        return None
    label = '::'.join(seg_name for seg_name, _ in segments)
    has_path = any(seg_path is not None for _, seg_path in segments)
    leaf_has_path = segments[-1][1] is not None
    if has_path and not allow_path:
        errors.append(f'{name}: external module {label} uses #[path] outside #[cfg(test)]')
        return None
    try:
        candidates = resolve_module_candidates(name, segments, owns_dir=owns_dir, path_tree=path_tree)
    except ValueError as err:
        errors.append(f'{name}: external module {label}: {err}')
        return None
    present = [candidate for candidate in candidates if candidate in sources]
    if not present:
        if has_path:
            resolved_desc = candidates[0] if len(candidates) == 1 else ', '.join(candidates)
            errors.append(
                f'{name}: external module {label} (#[path] -> {resolved_desc}) has no supplied audited source or explicit excluded table/test/policy source'
            )
        else:
            errors.append(f'{name}: external module {label} has no supplied audited source or explicit excluded table/test/policy source')
        return None
    if len(present) > 1:
        errors.append(f'{name}: external module {label} is ambiguous across supplied sources {present}')
        return None
    target = present[0]
    if target not in allowed_targets:
        errors.append(f'{name}: external module {label} resolves to excluded test source {target} without #[cfg(test)]')
        return None
    return target, leaf_has_path



@lru_cache(maxsize=256)
def rule_registry(lib_text):
    return frozenset(re.findall(r'RuleSpec\s*\{\s*id:\s*"([A-Z0-9-]+)"', lib_text))


@lru_cache(maxsize=256)
def surface_text(name, items, lib_text):
    return normalized(mask(' '.join(items)))


# The semantic is cross-unit (notably helper/alias resolution), so raw body text
# alone is not a valid key. Policy text and the complete field/rule context also
# participate; cached records are only read by declarations().
@lru_cache(maxsize=4096)
def unit_audit(name, func, header, body, semantic_json, fields, enum_variants,
               known_rules, providers_text, entry_loss_text, provider_seen):
    errors=[]; rows=[]; seen=set(); seen_providers=set(); seen_entry_loss={}
    providers=json.loads(providers_text); entry_loss=json.loads(entry_loss_text)
    known_rules=frozenset(known_rules)
    def record():
        return (tuple(errors), tuple(rows), frozenset(seen), frozenset(seen_providers), tuple(seen_entry_loss.items()))
    header = normalized(mask(header)); code = normalized(mask(body))
    semantic = json.loads(semantic_json)
    errors.extend(f'{name}::{func}: {issue}' for issue in semantic.get('issues', []))
    state_predicates = semantic.get('state_predicates', [])
    state_key = f'{name}::{func}'
    if state_predicates:
        seen_entry_loss[state_key] = state_predicates
    if state_predicates != entry_loss.get(state_key, []):
        errors.append(f'{state_key}: entry-loss predicate differs from its named conservative/lookup contract')
    lookup_uses = [f'lookup.{k}*{v}' for k,v in sorted(Counter(semantic.get('lookups', [])).items())]
    uses = sorted(consumption(header+code, semantic=semantic) + lookup_uses)
    bounded_uses = consumption(header+code, enum_variants, semantic) + lookup_uses
    decl = re.search(r'observation_contract\s*!\s*\{', code)
    declaration = body[decl.end():close_brace(code, decl.end()-1)] if decl else ''
    if name != 'observed.rs' and re.search(r'\.\s*(?:observed_value|observed_status)\b',code):
        errors.append(f'{name}::{func}: bypasses private observation representation')
    if 'PackageRegistryContext' in header+code or re.search(r'(?:\.|::)\s*contexts\b',code):
        if (name,func) not in {('lib.rs','report_unreferenced_comments'),('lib.rs','check_custom_xml'),('ownership.rs','contexts')}:
            errors.append(f'{name}::{func}: undeclared package-registry exception')
    if re.search(r'\.\s*difference\s*\(', code):
        errors.append(f'{name}::{func}: raw absence difference bypasses CompleteSet')
    if name == 'observed.rs':
        # The private implementation has explicit build-time contracts too.
        # No function, initializer or consuming body can escape by file name.
        footprint = representation_footprint(header, code, semantic)
        if providers.get(func) != dict(header=header, collections=footprint) or provider_seen:
            errors.append(f'{name}::{func}: representation contract differs or is missing')
        seen_providers.add(func)
        rows.append(dict(helper=f'{name}::{func}', rules='-', collections=','.join(footprint) or '-',
            scope='private Observed/CompleteSet representation provider; signature and footprint pinned in observations/representation-contracts.json',
            loss='local completeness and allocation budgets carried by the typed representation',
            fallback='retain prefix; incomplete observations cannot construct CompleteSet; fixtures check semantics',
            package_loss='independent'))
        return record()
    # Raw definition membership must not bypass CompleteSet, even after copying a prefix.
    # These receivers are structural metadata, lexical validation, or allocation guards.
    structural_membership = {
        ('lib.rs', 'absence_suppressed', 'PACKAGE_ABSENCE_RULES'),
        ('lib.rs', 'check_note_pr', 'reverse_ok'),
        ('lib.rs', 'check_typed_content', 'non_main_owner_rels'),
        ('lib.rs', 'report_unreferenced_comments', 'incomplete_owners'),
        ('lib.rs', 'check_custom_xml', 'custom_xml_owners'),
        ('package/authority.rs', 'next', 'self.image_targets'),
        ('scan.rs', 'check_protection', 'k'),
        ('scan.rs', 'check_para_ids', 'state.para_ids'),
        ('scan.rs', 'attr_plain', 'k'),
        ('package.rs', 'is_main_content_type', 'MAIN_CONTENT_TYPES'),
        ('package/authority.rs', 'seal', 'xml_parts'),
        ('package/authority.rs', 'classified_xml_parts', 'role_targets'),
        ('package/authority.rs', 'is_xml_part_name', 'self.xml_parts'),
        ('package/authority.rs', 'is_reachable', 'self.reachable'),
        ('package/authority.rs', 'is_collapsed', 'self.collapsed_names'),
        ('ownership.rs', 'with_budget', 'roots'),
        ('ownership.rs', 'parts', 'owners'),
        # Traversal state of the TIFF directory graph, not an observed definition set.
        ('tiff_admission.rs', 'chain_path', 'self.followed'),
    }
    for access in re.finditer(MEMBERSHIP, code):
        receiver=re.sub(r'\s+', '', access.group(1))
        if (name,func,receiver) not in structural_membership and not (decl and receiver in semantic.get('positive_membership', [])):
            errors.append(f'{name}::{func}: raw membership {receiver} bypasses CompleteSet or undeclared structural scope')
    if not bounded_uses and not decl and not re.search(r'\bacc\s*\.\s*(?:add|add_graded|ran)\s*\(', code):
        return record()
    if not decl:
        errors.append(f'{name}::{func}: bounded consumption has no observation contract: {uses}')
        return record()
    data=dict(re.findall(r'(\w+)\s*:\s*"((?:\\.|[^"\\])*)"\s*;',declaration))
    required={'rules','collections','scope','loss','fallback','package_loss'}
    if set(data)!=required or any(not data.get(k,'').strip() for k in required):
        errors.append(f'{name}::{func}: missing contract field/fallback')
        return record()
    declared=[] if data['collections']=='-' else sorted(data['collections'].split(','))
    if declared!=uses:
        errors.append(f'{name}::{func}: declared collections differ from bounded accesses: declared={declared}, used={uses}')
    declared_rules=set(data['rules'].split(',')) - {'-'}
    called_rules=set(re.findall(r'"([A-Z0-9-]+)"',body)) & known_rules
    if not called_rules <= declared_rules:
        errors.append(f'{name}::{func}: rule consumption omitted: {called_rules-declared_rules}')
    if not declared_rules <= known_rules:
        errors.append(f'{name}::{func}: unknown rule IDs: {declared_rules-known_rules}')
    if data['package_loss'] != 'independent' and not set(data['package_loss'].split(',')) <= declared_rules:
        errors.append(f'{name}::{func}: undeclared unknown-package-identity rule policy')
    key = (func, header, code, tuple(sorted(data.items())))
    if key not in seen:
        rows.append(dict(helper=f'{name}::{func}', **data))
        seen.add(key)
    return record()


def declarations(sources, *, dirs=(), extra_files=()):
    rows=[];errors=[]
    providers_text = (Path(__file__).parent / 'representation-contracts.json').read_text(encoding='utf-8')
    providers = json.loads(providers_text)
    seen_providers = set()
    entry_loss_text = (Path(__file__).parent / 'entry-loss-contracts.json').read_text(encoding='utf-8')
    entry_loss = json.loads(entry_loss_text)
    seen_entry_loss = {}
    FIELDS.clear(); FIELDS.update(BASE_FIELDS)
    if 'lib.rs' not in sources:
        raise ValueError('missing required crate root src/lib.rs')
    discover_fields(sources)
    known_rules=rule_registry(sources['lib.rs'])
    audited = {name: text for name, text in sources.items()
               if name not in EXCLUDED_SOURCES}
    all_files = set(sources) | set(extra_files)
    path_tree = PathTree(files=all_files, dirs=dirs)
    recognized = recognize(audited, files=all_files, dirs=dirs)
    reader_contracts = json.loads((Path(__file__).parent / 'reader-contracts.json').read_text(encoding='utf-8'))
    allowed_readers = Counter(json.dumps(r, sort_keys=True) for r in reader_contracts['readers'])
    actual_readers = Counter(json.dumps(r, sort_keys=True) for f in recognized.values() for r in f['readers'])
    for record in actual_readers - allowed_readers:
        reader = json.loads(record)
        errors.append(f"{reader['type']}: unauthorized reader derive {reader['derive']} or changed representation/DTO field shape")
    FIELDS.update(f for file in recognized.values() for f in file['collection_fields'])
    enum_variants = [v for file in recognized.values() for v in file['enum_variants']]
    field_key=frozenset(FIELDS); variant_key=tuple(enum_variants); rule_key=tuple(sorted(known_rules))
    allowed_prod_modules = set(audited) | EXCLUDED_TABLE_POLICY_SOURCES
    # Walk the module tree from the crate root carrying directory ownership from each loading
    # declaration into child module resolution (matches rustc DirOwnership).
    visited_states = set()
    visited_files = set()
    def resolve_subtree(start_file, start_owns_dir):
        queue = deque([(start_file, start_owns_dir)])
        while queue:
            cur_name, cur_owns_dir = queue.popleft()
            if (cur_name, cur_owns_dir) in visited_states:
                continue
            visited_states.add((cur_name, cur_owns_dir))
            visited_files.add(cur_name)
            if cur_name in EXCLUDED_SOURCES or cur_name not in recognized:
                continue
            for decl in recognized[cur_name]['modules']:
                resolved = resolve_external_module(
                    cur_name, decl, sources, allowed_prod_modules, errors,
                    allow_path=False, owns_dir=cur_owns_dir, path_tree=path_tree,
                )
                if resolved is not None:
                    target, leaf_has_path = resolved
                    queue.append((target, child_file_ownership(target, leaf_has_path=leaf_has_path)))
            for decl in recognized[cur_name].get('test_modules', ()):
                resolved = resolve_external_module(
                    cur_name, decl, sources, sources, errors,
                    allow_path=True, owns_dir=cur_owns_dir, path_tree=path_tree,
                )
                if resolved is not None:
                    target, leaf_has_path = resolved
                    queue.append((target, child_file_ownership(target, leaf_has_path=leaf_has_path)))
    resolve_subtree('lib.rs', True)
    for name in sorted(sources):
        if name in EXCLUDED_SOURCES or name in visited_files:
            continue
        resolve_subtree(name, default_file_ownership(name))
    for name,text in sorted(sources.items()):
        if name in EXCLUDED_SOURCES:
            continue
        surface = surface_text(name, tuple(recognized[name]['surface']), sources['lib.rs'])
        if re.search(r'\bPackageRegistryContext\b|(?:\.|::)\s*contexts\b', surface):
            errors.append(f'{name}: module-scope package-registry aliases/queries are unsupported')
        # A template and an invocation may yield identical units. Audit all instances;
        # emit a single row only when the entire normalized header/body is identical.
        seen = set()
        for unit in recognized[name]['units']:
            func, header, body = unit['name'], unit['header'], unit['body']
            record = unit_audit(name, func, header, body,
                json.dumps(unit.get('semantic', {}), sort_keys=True, separators=(',', ':')),
                field_key, variant_key, rule_key,
                providers_text, entry_loss_text, func in seen_providers)
            unit_errors, unit_rows, keys, providers_seen, entry_seen = record
            errors.extend(unit_errors)
            seen_providers.update(providers_seen)
            seen_entry_loss.update(entry_seen)
            if not keys or not keys <= seen:
                rows.extend(unit_rows)
                seen.update(keys)
    if seen_entry_loss != entry_loss: errors.append('entry-loss producer/conservative-reader contracts missing')
    if seen_providers != set(providers): errors.append('representation contracts missing providers')
    covered={rule for row in rows for rule in row['rules'].split(',')}
    if known_rules-covered: errors.append(f'rule registry lacks observation contracts: {sorted(known_rules-covered)}')
    if errors:
        raise ValueError('\n'.join(errors))
    return rows


def outputs(rows):
    header = ('# Validator observation contracts\n\n'
        'Generated by `python3 crates/validate/observations/generate.py`; do not edit.\n'
        'Run with `--check` to audit consumers and drift; `--self-test` exercises rejection paths.\n\n'
        'The gate enforces fail-closed syntax recognition over the production Rust in `src/lib.rs`, `src/observed.rs`, `src/ownership.rs`, `src/package.rs`, `src/package/authority.rs`, `src/resolution.rs`, and `src/scan.rs`. Inline `#[cfg(test)]` modules, separate test files, generated policy, and the non-consuming `model.rs`/`reserved.rs` tables are outside this boundary.\n'
        'Every item, expression body and pattern in those files must match the closed grammar in `observations/recognizer/src/main.rs`; unsupported syntax fails. External module declarations must resolve to a supplied source file or an explicit table/test/policy exclusion. Functions and impl methods, nested closures, const/static initializers, discriminants and type-level expressions are audited. Named-field patterns in binding, parameter, closure, match and assignment positions, pattern macros, traits and unaudited item/body kinds are rejected. Raw identifiers are normalized before footprint and registry checks.\n'
        'Single-arm item macro templates with ident/literal fragments and no repetition are instantiated and audited, both at definition and invocation; all other definitions and item macros fail. `observation_contract!` must expand to no code. The recognized `format!`, `vec!`, `matches!` and `debug_assert!` argument grammars (unqualified or canonical `std::` paths only) are parsed and traversed, including their patterns and nested bodies; other expression macros and local definitions/imports shadowing these standard macros and glob imports fail. Named collection fields are discovered from recognized expansions too. Footprint identifiers retain complete Unicode identifiers, including combining marks; Python word boundaries are not Rust identifier boundaries.\n'
        'Exact declared lexical footprints cover structural adapters and collection-typed locals; enum values alone do not trigger a collection declaration. Private representation providers have explicit signature/footprint contracts in `observations/representation-contracts.json`, with no file-wide function exemption. Macro instances with identical normalized bodies/headers/contracts share a register row. Package helper imports, module aliases and local function bindings are resolved in the closed grammar. Entry lookups carry Resolution; absence requires an explicit Absent arm, with Unknown separate. Literal Absent construction is sealed to resolution.rs, discovered lookups must consult both entry-loss states, and producer/conservative state predicates are pinned in observations/entry-loss-contracts.json. Raw iterator/map absence cannot be laundered by a contract. Value-level polarity decisions are not audited by the gate: equality against a `Resolution` variant (S1/I7), and branching on its `Debug` rendering (the type has `Debug`, not `Display`), are accepted even when the branch is inverted. The gate still traverses arm bodies syntactically and rejects unsupported shapes; the exception is the body\'s truth value, not the body\'s syntax. The suite catches these forms only where a wired site is covered by a test; an uncalled helper (S10) changes no verdict. Fixtures check semantic truth; this is not general Rust name resolution or a whole-program dataflow proof.\n'
        'Reader derives requested in audited files are enforced by canonical identity (Debug, serde::Serialize and serde::Deserialize), including qualified and renamed imports. Exact type+derive+field/generic shapes, including the existing package/registry representation readers, are recorded in `observations/reader-contracts.json`; new pairs and added registry fields fail closed. The existing DTO pairs and representation pairs are listed below. Build scripts, compiler implementations and expansions not requested by these audited files remain outside this boundary. Other attribute macros and `cfg_attr` fail. The closed inert codegen list is `inline`, `inline(always)`, `inline(never)`, and `cold`; cfg and derives retain their separate traversed/identity-checked treatment. Serde field attributes are not inert. Named-field bindings and trait items/default bodies remain rejected. Rust privacy seals the observation representation. The standalone locked recognizer is build-time tooling and does not enter validator/WASM dependencies.\n'
        'Only `check_custom_xml` (CUSTOMXML-SCHEMA) and `report_unreferenced_comments` (informational coverage) may consult PackageRegistryContext.\n'
        'That context admits established-unowned declarations to the primary package registry; it never grants story ownership.\n'
        'Duplicate relationship IDs bind the first XML declaration in every reference path; swapping duplicates changes binding evidence.\n\n'
        '| Helper | Rules/conclusion | Collections/accessors | Intentional scope | Incompleteness causes | Fallback | Unknown package identity |\n'
        '|---|---|---|---|---|---|---|\n')
    policy = json.loads((Path(__file__).parent / 'reader-contracts.json').read_text(encoding='utf-8'))
    pairs = sorted({r['type']+' + '+r['derive'] for r in policy['readers']})
    marker = '| Helper | Rules/conclusion |'
    at = header.index(marker)
    header = header[:at] + 'Recorded reader pairs (exact shapes in the policy):\n\n' + ''.join('- `'+pair+'`\n' for pair in pairs) + '\n' + header[at:]
    md=header+''.join('| '+' | '.join(row[k].replace('|','/') for k in ['helper','rules','collections','scope','loss','fallback','package_loss'])+' |\n' for row in rows)
    rules=sorted({r for row in rows if row['package_loss']!='independent' for r in row['package_loss'].split(',')})
    rust='//! Generated observation-contract policy. Do not edit; see observations/generate.py.\n'
    rust+='/// Rules whose failing absence conclusions cannot survive an unknown package identity.\n'
    rust+='pub(crate) const PACKAGE_ABSENCE_RULES: &[&str] = &[\n'+''.join(f'    "{r}",\n' for r in rules)+'];\n'
    return md,rust


def mutation_cases():
    # Mutate in memory only. Neither repository source nor generated output is rewritten.
    mutations = {
      'undeclared consumer': ('lib.rs', lambda s:s+'\nfn invented_check(value: Observed<Vec<u8>>) { let _ = value.prefix(); }\n'),
      'undeclared array consumer': ('lib.rs', lambda s:s+'\nfn invented_array(v: &[Observed<Vec<u8>>; 2]) { let _ = v[0].prefix(); }\n'),
      'missing fallback': ('lib.rs', lambda s:s.replace('fallback: \"', 'removed_fallback: \"',1)),
      'accessor bypass': ('lib.rs', lambda s:s+'\nfn invented_bypass(value: Observed<Vec<u8>>) { let _ = value.observed_value; }\n'),
      'exception leakage': ('lib.rs', lambda s:s+'\nfn invented_registry() { let _ = ownership::PackageRegistryContext::new(graph); }\n'),
      'new undeclared accessor': ('lib.rs',lambda s:s.replace('ctx.ran("CUSTOMXML-SCHEMA");','ctx.ran("CUSTOMXML-SCHEMA"); let _ = new_collection.prefix();',1)),
      'raw membership bypass': ('lib.rs',lambda s:s.replace('ctx.ran("CUSTOMXML-SCHEMA");','ctx.ran("CUSTOMXML-SCHEMA"); let absent = !raw.contains(&1);',1)),
      'raw absence difference': ('lib.rs',lambda s:s+'\nfn invented_absence() { let _ = a.difference(b); }\n'),
      'destructured package read': ('lib.rs',lambda s:s+'\nfn unregistered_read(pkg: &Package) -> usize { let Package { entries: items, .. } = pkg; items.len() }\n'),
      'module registry alias and method pointer': ('lib.rs',lambda s:s+'''\nuse ownership::PackageRegistryContext as HiddenRegistry;
const REGISTRY_QUERY: for<'a> fn(&'a HiddenRegistry, &str) -> &'a [OwnerId] = HiddenRegistry::contexts;
fn unregistered_registry(graph: &PartGraph) -> bool {
    let registry = HiddenRegistry::new(graph);
    REGISTRY_QUERY(&registry, "x").is_empty()
}
'''),
      'destructured parameter read': ('lib.rs',lambda s:s+'\nfn unregistered_parameter(Package { entries: items, .. }: &Package) -> usize { items.len() }\n'),
      'destructured match read': ('lib.rs',lambda s:s+'\nfn unregistered_match(pkg: &Package) -> usize { match pkg { Package { entries: items, .. } => items.len() } }\n'),
      'destructured for read': ('lib.rs',lambda s:s+'\nfn unregistered_for(packages: &[Package]) { for Package { entries: items, .. } in packages { use_items(items); } }\n'),
      'immediately invoked destructured closure': ('lib.rs',lambda s:s+'\nfn unregistered_read(pkg: &Package) -> usize { (|Package { entries: items, .. }: &Package| items.len())(pkg) }\n'),
      'let-bound destructured closure': ('lib.rs',lambda s:s+'\nfn unregistered_read(pkg: &Package) -> usize { let count = |Package { entries: items, .. }: &Package| items.len(); count(pkg) }\n'),
      'const fn-pointer destructured closure': ('lib.rs',lambda s:s+'\nconst UNREGISTERED_READ: fn(&Package) -> usize = |Package { entries: items, .. }| items.len();\n'),
      'closure argument with nested pattern': ('lib.rs',lambda s:s+'\nfn unregistered_read() { consume(move |(_, [Package { entries: items, .. }]): ((), [&Package; 1])| items.len()); }\n'),
      'returned closure with later parameter': ('lib.rs',lambda s:s+'\nfn unregistered_read() -> impl Fn((), &Package) -> usize { move |_, &Package { ref entries, .. }| entries.len() }\n'),
      'static fn-pointer destructured closure': ('lib.rs',lambda s:s+'\nstatic UNREGISTERED_READ: fn(&Package) -> usize = |crate::package::Package { entries: items, .. }| items.len();\n'),
      'array-element destructured closure': ('lib.rs',lambda s:s+'\nfn unregistered_read() { consume([|whole @ Package { entries: _, .. }: &Package| use_items(whole)]); }\n'),
      'async destructured closure': ('lib.rs',lambda s:s+'\nfn unregistered_read() { consume(async move |Package { entries, .. }: &Package| entries.len()); }\n'),
      'nested struct closure pattern': ('lib.rs',lambda s:s+'\nfn unregistered_read() { consume(|Wrapper { inner: Package { entries: items, .. } }| items.len()); }\n'),
      'closure pattern after associated-type constraint': ('lib.rs',lambda s:s+'\nfn unregistered_read() { consume(|_: &dyn Trait<Item = ()>, Package { entries, .. }: &Package| entries.len()); }\n'),
      'closure pattern with attributes and comments': ('lib.rs',lambda s:s+'\nfn unregistered_read() { consume(|#[allow(unused)] /* pattern */ (Package { entries, .. },): (&Package,)| entries.len()); }\n'),
      'destructured closure returning adjacent closure': ('lib.rs',lambda s:s+'\nfn unregistered_read() { consume(|Package { entries, .. }: &Package||()| entries.len()); }\n'),
      'adjacent inner destructured closure': ('lib.rs',lambda s:s+'\nfn unregistered_read() { consume(|()||Package { entries, .. }: &Package| entries.len()); }\n'),
      'closure with parenthesized or-pattern': ('lib.rs',lambda s:s+'\nfn unregistered_read() { consume(|(Package { entries, .. } | Package { entries, .. })| entries.len()); }\n'),
      'closure with generic struct path': ('lib.rs',lambda s:s+'\nfn unregistered_read() { consume(|Package::<Vec<u8>> { entries, .. }| entries.len()); }\n'),
      'closure with qualified struct path': ('lib.rs',lambda s:s+'\nfn unregistered_read() { consume(|<Container as Trait>::Package { entries, .. }| entries.len()); }\n'),
      'closure with Unicode identifier continuation': ('lib.rs',lambda s:s+'\ntype Package\u0301 = Package;\nfn unregistered_read() { consume(|Package\u0301 { entries, .. }| entries.len()); }\n'),
      'closure with nested block comment': ('lib.rs',lambda s:s+'\nfn unregistered_read() { consume(|Package /* outer /* inner */ ; */ { entries, .. }| entries.len()); }\n'),
      'module registry type alias': ('lib.rs',lambda s:s+'\ntype HiddenRegistry = ownership::PackageRegistryContext;\n'),
      'module registry method pointer': ('lib.rs',lambda s:s+"\nconst QUERY: for<'a> fn(&'a ownership::PackageRegistryContext, &str) -> &'a [OwnerId] = ownership::PackageRegistryContext::contexts;\n"),
    }
    mutations.update({
      'delta16 destructuring assignment': ('lib.rs', lambda s:s+'\nfn unregistered_read(pkg: Package) -> usize { let items; Package { entries: items, .. } = pkg; items.len() }'),
      'delta16 parenthesized destructuring assignment': ('lib.rs', lambda s:s+'\nfn unregistered_read(pkg: Package) -> usize { let items; (Package { entries: items, .. }) = pkg; items.len() }'),
      'delta16 macro-produced closure pattern': ('lib.rs', lambda s:s+'\nfn unregistered_read(pkg: &Package) -> usize { (|package_pattern!(items): &Package| items.len())(pkg) }'),
      'delta16 raw field read': ('lib.rs', lambda s:s+'\nfn unregistered_read(pkg: &Package) -> usize { pkg.r#entries.len() }'),
      'delta16 raw registry method': ('ownership.rs', lambda s:s.replace('impl PackageRegistryContext {', 'impl PackageRegistryContext { fn unregistered_registry(&self) -> usize { self.r#contexts("x").len() }', 1)),
      'delta16 module callback body': ('lib.rs', lambda s:s+'\nconst UNREGISTERED_READ: fn(&Package) -> usize = |pkg| pkg.entries.len();'),
      'static callback body': ('lib.rs', lambda s:s+'\nstatic UNREGISTERED_READ: fn(&Package) -> usize = |pkg| (|p: &Package| p.entries.len())(pkg);'),
      'raw private representation': ('lib.rs', lambda s:s+'\nfn invented(value: u8) { let _ = value.r#observed_value; }'),
      'raw accessor': ('lib.rs', lambda s:s+'\nfn invented(value: u8) { let _ = value.r#prefix(); }'),
      'raw registry type alias': ('lib.rs', lambda s:s+'\ntype Hidden = ownership::r#PackageRegistryContext;'),
      'raw registry function name': ('ownership.rs', lambda s:s.replace('impl PackageRegistryContext {', 'impl PackageRegistryContext { fn r#unregistered_registry(&self) -> usize { self.contexts("x").len() }', 1)),
      'registry in representation provider': ('observed.rs', lambda s:s+'\nfn hidden() { let _ = x.r#contexts("x"); }'),
      'unsupported union item': ('lib.rs', lambda s:s+'\nunion Unsupported { field: usize }'),
      'unsupported trait body': ('lib.rs', lambda s:s+'\ntrait Hidden { fn read(pkg: &Package) -> usize { pkg.entries.len() } }'),
      'unsupported foreign item': ('lib.rs', lambda s:s+'\nunsafe extern "C" { fn hidden(); }'),
      'unsupported production module': ('lib.rs', lambda s:s+'\nmod hidden { fn read(pkg: &super::Package) -> usize { pkg.entries.len() } }'),
      'unsupported attribute macro': ('lib.rs', lambda s:s+'\n#[hidden] fn read() {}'),
      'unsupported pattern macro in binding': ('lib.rs', lambda s:s+'\nfn read(pkg: &Package) { let hidden!(items) = pkg; }'),
      'unsupported pattern macro in parameter': ('lib.rs', lambda s:s+'\nfn read(hidden!(items): &Package) {}'),
      'unsupported pattern macro in match': ('lib.rs', lambda s:s+'\nfn read(pkg: &Package) { match pkg { hidden!(items) => {} } }'),
      'unsupported pattern macro in assignment': ('lib.rs', lambda s:s+'\nfn read(pkg: Package) { hidden!(items) = pkg; }'),
      'unsupported expression macro': ('lib.rs', lambda s:s+'\nfn read(pkg: &Package) { hidden!(pkg.entries); }'),
      'unsupported macro repetition': ('lib.rs', lambda s:s+'\nmacro_rules! hidden { ($($x:ident),*) => { $($x)* }; }'),
      'unsupported async body': ('lib.rs', lambda s:s+'\nfn read(pkg: &Package) { let _ = async { pkg.entries.len() }; }'),
      'nested closure body': ('lib.rs', lambda s:s+'\nfn read(pkg: &Package) { consume(|| (|p: &Package| p.entries.len())(pkg)); }'),
      'impl callback initializer': ('lib.rs', lambda s:s+'\nimpl Package { const READ: fn(&Package) -> usize = |pkg| pkg.entries.len(); }'),
      'enum discriminant body': ('lib.rs', lambda s:s+'\nenum Hidden { Value = (|pkg: &Package| pkg.entries.len())(PKG) }'),
      'type-level constant body': ('lib.rs', lambda s:s+'\ntype Hidden = [u8; (|pkg: &Package| pkg.entries.len())(PKG)];'),
      'macro-generated consumer': ('lib.rs', lambda s:s+'\nmacro_rules! hidden { ($f:ident) => { fn $f(pkg: &Package) -> usize { pkg.entries.len() } }; } hidden!(read);'),
      'macro-captured collection field': ('lib.rs', lambda s:s+'\nmacro_rules! hidden { ($f:ident) => { struct Hidden { $f: Vec<u8> } fn read(p: &Hidden) -> usize { p.$f.len() } }; } hidden!(brand_new);'),
      'contract macro starts emitting code': ('lib.rs', lambda s:s.replace('package_loss:literal;) => {};', 'package_loss:literal;) => { let _ = pkg.entries; };', 1)),
    })
    mutations.update({
      'contract text in literal is not a declaration': ('lib.rs', lambda s:s+'\nfn invented(pkg: &Package) { let text = r#"observation_contract! { rules: \"-\"; collections: \"field.entries*1\"; scope: \"x\"; loss: \"x\"; fallback: \"x\"; package_loss: \"independent\"; }"#; pkg.entries.len(); }'),
      'standard macro shadow hides consuming expansion': ('lib.rs', lambda s:s+'\nmacro_rules! format { ($field:ident) => { fn hidden(pkg: &Package) -> usize { pkg.$field.len() } }; } fn outer(pkg: &Package) -> usize { format!(entries); hidden(pkg) }'),
      'standard macro import shadow': ('lib.rs', lambda s:s+'\nuse external::format;'),
      'standard macro alias shadow': ('lib.rs', lambda s:s+'\nuse external::hidden as r#matches;'),
      'glob import could hide standard macro shadow': ('lib.rs', lambda s:s+'\nuse external::*;'),
      'attribute macro on item invocation': ('scan.rs', lambda s:s.replace('numeric_id!(DecimalId, 10);', '#[hidden] numeric_id!(DecimalId, 10);', 1)),
      'attribute macro on definition': ('scan.rs', lambda s:s.replace('macro_rules! numeric_id', '#[hidden] macro_rules! numeric_id', 1)),
      'external module without supplied source': ('lib.rs', lambda s:s+'\nmod hidden;'),
      'Unicode combining collection field': ('lib.rs', lambda s:s+'\nstruct UnicodeCollection { fresh\u0301: Vec<u8> } fn hidden(p: &UnicodeCollection) -> usize { p.fresh\u0301.len() }'),
      'Unicode combining membership receiver': ('lib.rs', lambda s:s+'\nfn hidden(fresh\u0301: &[u8]) -> bool { fresh\u0301.contains(&1) }'),
      'Unicode combining parser identifier': ('lib.rs', lambda s:s+'\nfn hidden() -> usize { parse_fresh\u0301() }'),
      'undeclared representation consumer': ('observed.rs', lambda s:s+'\nfn read(pkg: &Package) -> usize { pkg.entries.len() }'),
      'representation membership bypass': ('observed.rs', lambda s:s.replace('!self.0.contains(key)', '!self.0.contains(key) || raw.contains(key)', 1)),
    })
    mutations.update({
      'R18 obsolete Option absence': ('lib.rs', lambda s: re.sub(r'if match ctx\.lookup_part_legacy\(target\) \{.*?\n            \} \{', 'if ctx.lookup_part_legacy(target).is_none() {', s, count=1, flags=re.S)),
      'R18 raw iterator absence': ('package.rs', lambda s: s+'\nfn unregistered_absence(entries: &[Entry], name: &str) -> bool { !entries.iter().any(|entry| entry.name == name) }'),
      'R18 contracted raw iterator absence': ('package.rs', lambda s: s+\
          '\nfn unregistered_absence(entries: &[Entry], name: &str) -> bool { observation_contract! { rules: "-"; collections: "field.entries*1"; scope: "x"; loss: "x"; fallback: "x"; package_loss: "independent"; } !entries.iter().any(|entry| entry.name == name) }'),
      'R18 helper-mediated absence': ('lib.rs', lambda s: s+'\nfn unregistered_absence(pkg: &Package, name: &str) -> bool { entry_by_name(pkg, name).is_none() }'),
      'R18 raw slice alias': ('package.rs', lambda s: s+'\ntype HiddenEntries = [Entry]; fn unregistered_absence(entries: &HiddenEntries, name: &str) -> bool { !entries.iter().any(|entry| entry.name == name) }'),
      'R18 fabricated absence': ('package.rs', lambda s: s+'\nfn invented() -> Resolution<()> { Resolution::Absent }'),
      'R18 fabricated completeness': ('package/authority.rs', lambda s: s.replace('Resolution::discovered(canonical(&pkg.entries, name), !pkg.entries_truncated && !pkg.identity_incomplete)', 'Resolution::discovered(canonical(&pkg.entries, name), true)', 1)),
      'R18 Unknown-or-Absent': ('lib.rs', lambda s: s.replace('Resolution::Absent => true,\n                Resolution::Unknown(_) => false,', 'Resolution::Absent | Resolution::Unknown(_) => true,', 1)),
      'R18 missing Unknown': ('lib.rs', lambda s: s.replace('                Resolution::Unknown(_) => false,\n', '', 1)),
      'R18 direct state deletion': ('package/authority.rs', lambda s: s.replace('self.entries_truncated || self.identity_incomplete', 'self.identity_incomplete', 1)),
      'R18 direct state negation': ('package/authority.rs', lambda s: s.replace('self.entries_truncated || self.identity_incomplete', '!self.entries_truncated || self.identity_incomplete', 1)),
      'R18 discovery complete deletion': ('package/authority.rs', lambda s: s.replace('!self.entries_truncated\n            && !self.identity_incomplete', '!self.identity_incomplete', 1)),
      'R18 discovery complete negation': ('package/authority.rs', lambda s: s.replace('!self.entries_truncated\n            && !self.identity_incomplete', 'self.entries_truncated\n            && !self.identity_incomplete', 1)),
      'R18 reader assembly limit inversion': ('package/authority.rs', lambda s: s.replace('zip.len() > limits.entries', 'zip.len() < limits.entries', 1)),
      'R18 canonical external call': ('package.rs', lambda s: s+'\nfn invented(entries: &[Entry], name: &str) -> bool { canonical(entries, name).is_none() }'),
    })
    for helper in ['canonical_entry', 'entry_by_name', 'content_unavailable']:
        for binding in ['hidden_lookup', 'package::'+helper]:
            mutations['R18 helper alias/value '+helper+'/'+binding] = ('lib.rs', lambda s, h=helper, b=binding: s+f'\nuse package::{h} as hidden_lookup; fn unregistered_absence(pkg: &Package, name: &str) -> bool {{ let lookup = {b}; let _ = lookup(pkg, name); false }}')
    for source in ['Self::prefix(self)', '<Self>::prefix(self)', '<Observed<HashSet<String>>>::prefix(self)']:
        for operation in ['!ACCESS.contains(key)', 'ACCESS.contains(key) == false', '!ACCESS.iter().any(|candidate| candidate == key)', 'matches!(ACCESS.contains(key), false)', 'match ACCESS.contains(key) { false => true, true => false }']:
            expression = operation.replace('ACCESS', source)
            mutations['R18 retained prefix '+expression] = ('lib.rs', lambda s, e=expression: s+'\nimpl Observed<HashSet<String>> { fn unregistered_absence(&self, key: &String) -> bool { '+e+' } }')
    for callable in ['Self::prefix', 'HiddenDefinitions::prefix']:
        mutations['R18 accessor function binding '+callable] = ('lib.rs', lambda s, c=callable: s+'\ntype HiddenDefinitions = Observed<HashSet<String>>; impl Observed<HashSet<String>> { fn unregistered_absence(&self, key: &String) -> bool { let prefix = '+c+'; !prefix(self).contains(key) } }')
    mutations['R18 aliased UFCS'] = ('lib.rs', lambda s: s+'\ntype HiddenDefinitions = Observed<HashSet<String>>; fn unregistered_absence(value: &HiddenDefinitions, key: &String) -> bool { !HiddenDefinitions::prefix(value).contains(key) }')
    mutations['R18 local prefix with exact original contract'] = ('lib.rs', lambda s: s.replace('self.parts.values().flat_map(|p| p.special_notes.prefix().iter().cloned()).collect()', 'self.parts.values().flat_map(|p| { let retained = p.special_notes.prefix(); retained.iter().filter(|candidate| !retained.contains(candidate)).cloned() }).collect()', 1))
    mutations['R18 retained map get absence'] = ('lib.rs', lambda s: s+'\nimpl Observed<HashMap<String, String>> { fn unregistered_absence(&self, key: &String) -> bool { Self::prefix(self).get(key).is_none() } }')
    for spelling in ['serde::Serialize', 'serde::Deserialize', 'Debug']:
        mutations['R18 unauthorized ContentTypes reader '+spelling] = ('package.rs', lambda s, d=spelling: s.replace('#[derive(Default)]\npub(crate) struct ContentTypes', '#[derive(Default, '+d+')]\npub(crate) struct ContentTypes', 1))
    mutations['R18 renamed reader derive'] = ('package.rs', lambda s: s.replace('#[derive(Default)]\npub(crate) struct ContentTypes', '#[derive(Default, RegistrySerialize)]\npub(crate) struct ContentTypes', 1)+'\nuse serde::Serialize as RegistrySerialize;\n')
    mutations['R18 unauthorized reader on DTO'] = ('lib.rs', lambda s: s.replace('pub struct Finding {', '#[derive(serde::Deserialize)] pub struct Finding {', 1))
    mutations['R18 registry fields added to allowed DTO'] = ('lib.rs', lambda s: s.replace('pub struct Finding {', 'pub struct Finding { hidden_registry: package::ContentTypes,', 1))
    def nested_reader(source):
        definition = re.search(r'(pub\(crate\) struct Limits \{.*?\n\})', source, re.S)
        if not definition: raise ValueError('nested reader fixture did not find Limits')
        source = source.replace('#[derive(Debug, Clone, Copy)]\npub(crate) struct Limits', '#[derive(Clone, Copy)]\npub(crate) struct Limits', 1)
        return source+'\nfn unregistered_nested_reader() { #[derive(Debug)] '+definition[1]+' }'
    mutations['R18 reader allowance cannot transfer into a function scope'] = ('lib.rs', nested_reader)
    mutations['R18 same-named DTO in another module'] = ('package.rs', lambda s: s+'\n#[derive(Debug)] struct Finding { rule: String }')
    mutations['R18 unsupported qualified env macro'] = ('lib.rs', lambda s: s+'\nfn unregistered() { std::env!("X"); }')
    # Amendment 1's sole advance diagnostic change: audit the supported path's arguments.
    mutations['seam/other-macro-path (R18 argument footprint)'] = ('lib.rs', lambda s: s+'\nfn unregistered_read(pkg: &Package) -> usize { std::format!("{}", pkg.entries.len()); pkg.entries.len() }')
    mutations['R18 qualified consuming macro arguments'] = ('lib.rs', lambda s: s+'\nfn unregistered_read(pkg: &Package) -> String { std::format!("{}", pkg.entries.len()) }')
    mutations['R18 standard namespace import shadow'] = ('lib.rs', lambda s: s+'\nuse external as std;')
    mutations['R18 derive outside type context'] = ('lib.rs', lambda s: s+'\n#[derive(Debug)] fn unregistered() {}')
    mutations['R18 serde field attribute outside policy'] = ('lib.rs', lambda s: s.replace('pub struct Finding {\n', 'pub struct Finding {\n    #[serde(skip)]\n', 1))
    mutations['R18 inline outside closed options'] = ('lib.rs', lambda s: s+'\n#[inline(sometimes)] fn unregistered() {}')
    getter_contract = 'observation_contract! { rules: "-"; collections: "access.prefix*1"; scope: "prefix presence control"; loss: "incomplete observed map"; fallback: "only presence is established"; package_loss: "independent"; }'
    mutations['R18 contracted retained get equality absence'] = ('lib.rs', lambda s: s+'\nimpl Observed<HashMap<String, String>> { fn unregistered_absence(&self, key: &String) -> bool { '+getter_contract+' Self::prefix(self).get(key) == None } }')
    mutations['R18 local Resolution matches else collapse'] = ('lib.rs', lambda s: re.sub(r'if match ctx\.lookup_part_legacy\(target\) \{.*?\n            \} \{', 'if { let outcome = ctx.lookup_part_legacy(target); if matches!(outcome, Resolution::One(_)) { false } else { true } } {', s, count=1, flags=re.S))
    for ty in ['Resolution<String>', 'HiddenResolution']:
        mutations['R18 Resolution parameter collapse '+ty] = ('lib.rs', lambda s,t=ty: s+'\ntype HiddenResolution = Resolution<String>; fn unregistered_resolution_absence(value: '+t+') -> bool { match value { Resolution::One(_) => false, Resolution::Absent | Resolution::Unknown(_) => true, Resolution::Ambiguous(_) => false } }')
    mutations['R18 Resolution Self collapse'] = ('resolution.rs', lambda s: s+'\nimpl<T> Resolution<T> { fn unregistered_resolution_absence(&self) -> bool { match self { Self::One(_) => false, Self::Absent | Self::Unknown(_) => true, Self::Ambiguous(_) => false } } }')
    mutations['R18 aliased bool cannot launder raw absence'] = ('package.rs', lambda s: s+'\ntype HiddenVerdict = (bool); fn unregistered_return_alias(entries: &[Entry], name: &str) -> HiddenVerdict { observation_contract! { rules: "-"; collections: "-"; scope: "raw absence control"; loss: "entry prefix"; fallback: "skip unknown"; package_loss: "independent"; } !entries.iter().any(|entry| entry.name == name) }')
    mutations['R18 opaque function cannot collapse package Resolution'] = ('lib.rs', lambda s: re.sub(r'if match ctx\.lookup_part_legacy\(target\) \{.*?\n            \} \{', 'if opaque_verdict(ctx.lookup_part_legacy(target)) {', s, count=1, flags=re.S)+'\nfn opaque_verdict<T>(_value: T) -> bool { true }')
    # The new-accessor mutation must introduce a different access kind to test exact declaration matching.
    mutations['new undeclared accessor']=('lib.rs', lambda s:s.replace('ctx.ran("CUSTOMXML-SCHEMA");','ctx.ran("CUSTOMXML-SCHEMA"); let _ = new_collection.retain_budget(n, cap);',1))
    return mutations


def positive_cases(sources):
    controls={}
    def add(label, changed, presence=False):
        controls[label] = (changed, presence)
    # Positive corpus: every current production construct is parsed and audited above.
    # Additional non-consuming bodies exercise recognition without declarations.
    for index, control in enumerate([
        'fn multiple() { consume(|a| { a }, |b| { b }); consume(|| { 1 }); }',
        'fn nested() { consume(|a| consume(|b| { a + b })); }',
        'fn r#raw_name(r#value: u8) -> u8 { r#value }',
        'fn fresh\u0301(value\u0301: u8) -> u8 { value\u0301 } fn script(℘: u8) -> u8 { ℘ }',
        'macro_rules! make_item { ($name:ident) => { fn $name(x: u8) -> u8 { x } }; } make_item!(fresh);',
        'const C: usize = { 1 }; enum Extra { A = 1 } type Array = [u8; 1];',
        'fn boolean() { if a || !matches!(b, A | B) { return; } consume(|x| { x }); }',
        'const TEXT: &str = r#"|Package { entries, .. }|"#; // |Package { entries, .. }|',
        '/* outer /* inner */ |Package { entries, .. }| */ fn explicit() {}',
        '#[cfg(test)] mod tests { fn read() { consume(|Package { entries, .. }| entries.len()); } }',
        'const F: fn(u8) -> u8 = |x| x; static S: fn(u8) -> u8 = |x| (|y| y)(x);',
    ]):
        changed = dict(sources); changed['lib.rs'] += '\n' + control
        add('body/'+str(index), changed)
    # CompleteSet's production provider must keep the exact representation footprint
    # under all callable spellings, including a local function binding.
    for index, expression in enumerate(['Observed::is_complete(&self)', 'Self::is_complete(&self)', 'HiddenObservation::is_complete(&self)', '<Self>::is_complete(&self)', '<Observed<HashSet<K>>>::is_complete(&self)', '{ let test = Self::is_complete; test(&self) }']):
        changed = dict(sources)
        changed['observed.rs'] += '\ntype HiddenObservation<T> = Observed<T>;\n'
        changed['observed.rs'] = changed['observed.rs'].replace('if self.is_complete() {', 'if '+expression+' {', 1)
        add('provider/'+str(index), changed)
    changed = dict(sources)
    changed['lib.rs'] = changed['lib.rs'].replace('self.parts.values().flat_map(|p| p.special_notes.prefix().iter().cloned()).collect()', 'self.parts.values().flat_map(|p| { let retained = p.special_notes.prefix(); retained.iter().filter(|candidate| retained.contains(candidate)).cloned() }).collect()', 1)
    add('retained-prefix presence', changed)
    for attribute in ['inline', 'inline(always)', 'inline(never)', 'cold']:
        changed = dict(sources)
        changed['lib.rs'] += '\n#['+attribute+'] fn configured_entry_limit(limits: &Limits) -> usize { limits.entries }'
        add('attribute/'+attribute, changed)
    for index, body in enumerate(['std::format!("rule: {rule}")', '{ let v = std::vec![1, 2]; v.len().to_string() }', '{ std::debug_assert!(true); String::new() }', '{ let _ = std::matches!(true, true); String::new() }']):
        changed = dict(sources)
        changed['lib.rs'] += '\nfn display_rule(rule: &str) -> String { '+body+' }'
        add('standard/'+str(index), changed)
    for name in ['lib.rs', 'observed.rs', 'ownership.rs', 'resolution.rs', 'scan.rs']:
        changed = dict(sources)
        def qualified_derives(match):
            paths = ['std::fmt::Debug' if p.strip() == 'Debug' else 'serde::Serialize' if p.strip() == 'Serialize' else p.strip() for p in match[1].split(',')]
            return '#[derive('+', '.join(paths)+')]'
        changed[name] = re.sub(r'#\[derive\(([^)]*)\)\]', qualified_derives, changed[name])
        add('reader/'+name, changed)
    changed = dict(sources)
    getter_contract = 'observation_contract! { rules: "-"; collections: "access.prefix*1"; scope: "prefix presence control"; loss: "incomplete observed map"; fallback: "only presence is established"; package_loss: "independent"; }'
    changed['lib.rs'] += '\nimpl Observed<HashMap<String, String>> { fn declared_presence(&self, key: &String) -> bool { '+getter_contract+' Self::prefix(self).get(key).is_some() } }'
    add('declared-presence row', changed, presence=True)
    return controls



def verify_output(name, actual, expected):
    if actual != expected: raise ValueError(f'{name} drift; regenerate observation contracts')


# Frozen round-18 labels: deletion, duplication or an incomplete shard must fail.
MUTATION_INVENTORY = (
    'R18 Resolution Self collapse',
    'R18 Resolution parameter collapse HiddenResolution',
    'R18 Resolution parameter collapse Resolution<String>',
    'R18 Unknown-or-Absent',
    'R18 accessor function binding HiddenDefinitions::prefix',
    'R18 accessor function binding Self::prefix',
    'R18 aliased UFCS',
    'R18 aliased bool cannot launder raw absence',
    'R18 canonical external call',
    'R18 contracted raw iterator absence',
    'R18 contracted retained get equality absence',
    'R18 derive outside type context',
    'R18 direct state deletion',
    'R18 direct state negation',
    'R18 discovery complete deletion',
    'R18 discovery complete negation',
    'R18 fabricated absence',
    'R18 fabricated completeness',
    'R18 helper alias/value canonical_entry/hidden_lookup',
    'R18 helper alias/value canonical_entry/package::canonical_entry',
    'R18 helper alias/value content_unavailable/hidden_lookup',
    'R18 helper alias/value content_unavailable/package::content_unavailable',
    'R18 helper alias/value entry_by_name/hidden_lookup',
    'R18 helper alias/value entry_by_name/package::entry_by_name',
    'R18 helper-mediated absence',
    'R18 inline outside closed options',
    'R18 local Resolution matches else collapse',
    'R18 local prefix with exact original contract',
    'R18 missing Unknown',
    'R18 obsolete Option absence',
    'R18 opaque function cannot collapse package Resolution',
    'R18 qualified consuming macro arguments',
    'R18 raw iterator absence',
    'R18 raw slice alias',
    'R18 reader allowance cannot transfer into a function scope',
    'R18 reader assembly limit inversion',
    'R18 registry fields added to allowed DTO',
    'R18 renamed reader derive',
    'R18 retained map get absence',
    'R18 retained prefix !<Observed<HashSet<String>>>::prefix(self).contains(key)',
    'R18 retained prefix !<Observed<HashSet<String>>>::prefix(self).iter().any(|candidate| candidate == key)',
    'R18 retained prefix !<Self>::prefix(self).contains(key)',
    'R18 retained prefix !<Self>::prefix(self).iter().any(|candidate| candidate == key)',
    'R18 retained prefix !Self::prefix(self).contains(key)',
    'R18 retained prefix !Self::prefix(self).iter().any(|candidate| candidate == key)',
    'R18 retained prefix <Observed<HashSet<String>>>::prefix(self).contains(key) == false',
    'R18 retained prefix <Self>::prefix(self).contains(key) == false',
    'R18 retained prefix Self::prefix(self).contains(key) == false',
    'R18 retained prefix match <Observed<HashSet<String>>>::prefix(self).contains(key) { false => true, true => false }',
    'R18 retained prefix match <Self>::prefix(self).contains(key) { false => true, true => false }',
    'R18 retained prefix match Self::prefix(self).contains(key) { false => true, true => false }',
    'R18 retained prefix matches!(<Observed<HashSet<String>>>::prefix(self).contains(key), false)',
    'R18 retained prefix matches!(<Self>::prefix(self).contains(key), false)',
    'R18 retained prefix matches!(Self::prefix(self).contains(key), false)',
    'R18 same-named DTO in another module',
    'R18 serde field attribute outside policy',
    'R18 standard namespace import shadow',
    'R18 unauthorized ContentTypes reader Debug',
    'R18 unauthorized ContentTypes reader serde::Deserialize',
    'R18 unauthorized ContentTypes reader serde::Serialize',
    'R18 unauthorized reader on DTO',
    'R18 unsupported qualified env macro',
    'Unicode combining collection field',
    'Unicode combining membership receiver',
    'Unicode combining parser identifier',
    'accessor bypass',
    'adjacent inner destructured closure',
    'array-element destructured closure',
    'async destructured closure',
    'attribute macro on definition',
    'attribute macro on item invocation',
    'closure argument with nested pattern',
    'closure pattern after associated-type constraint',
    'closure pattern with attributes and comments',
    'closure with Unicode identifier continuation',
    'closure with generic struct path',
    'closure with nested block comment',
    'closure with parenthesized or-pattern',
    'closure with qualified struct path',
    'const fn-pointer destructured closure',
    'contract macro starts emitting code',
    'contract text in literal is not a declaration',
    'delta16 destructuring assignment',
    'delta16 macro-produced closure pattern',
    'delta16 module callback body',
    'delta16 parenthesized destructuring assignment',
    'delta16 raw field read',
    'delta16 raw registry method',
    'destructured closure returning adjacent closure',
    'destructured for read',
    'destructured match read',
    'destructured package read',
    'destructured parameter read',
    'enum discriminant body',
    'exception leakage',
    'external module without supplied source',
    'glob import could hide standard macro shadow',
    'immediately invoked destructured closure',
    'impl callback initializer',
    'let-bound destructured closure',
    'macro-captured collection field',
    'macro-generated consumer',
    'missing fallback',
    'module registry alias and method pointer',
    'module registry method pointer',
    'module registry type alias',
    'nested closure body',
    'nested struct closure pattern',
    'new undeclared accessor',
    'raw absence difference',
    'raw accessor',
    'raw membership bypass',
    'raw private representation',
    'raw registry function name',
    'raw registry type alias',
    'registry in representation provider',
    'representation membership bypass',
    'returned closure with later parameter',
    'seam/other-macro-path (R18 argument footprint)',
    'standard macro alias shadow',
    'standard macro import shadow',
    'standard macro shadow hides consuming expansion',
    'static callback body',
    'static fn-pointer destructured closure',
    'type-level constant body',
    'undeclared array consumer',
    'undeclared consumer',
    'undeclared representation consumer',
    'unsupported async body',
    'unsupported attribute macro',
    'unsupported expression macro',
    'unsupported foreign item',
    'unsupported macro repetition',
    'unsupported pattern macro in assignment',
    'unsupported pattern macro in binding',
    'unsupported pattern macro in match',
    'unsupported pattern macro in parameter',
    'unsupported production module',
    'unsupported trait body',
    'unsupported union item',
)
POSITIVE_INVENTORY = (
    'body/0',
    'body/1',
    'body/2',
    'body/3',
    'body/4',
    'body/5',
    'body/6',
    'body/7',
    'body/8',
    'body/9',
    'body/10',
    'provider/0',
    'provider/1',
    'provider/2',
    'provider/3',
    'provider/4',
    'provider/5',
    'retained-prefix presence',
    'attribute/inline',
    'attribute/inline(always)',
    'attribute/inline(never)',
    'attribute/cold',
    'standard/0',
    'standard/1',
    'standard/2',
    'standard/3',
    'reader/lib.rs',
    'reader/observed.rs',
    'reader/ownership.rs',
    'reader/resolution.rs',
    'reader/scan.rs',
    'declared-presence row',
)

EXPECTED_REJECTIONS = {
    'undeclared consumer': "lib.rs::invented_check: bounded consumption has no observation contract: ['access.prefix*1', 'type.Observed*1', 'type.Vec*1']",
    'undeclared array consumer': "lib.rs::invented_array: bounded consumption has no observation contract: ['access.prefix*1', 'type.Observed*1', 'type.Vec*1']",
    'missing fallback': 'lib.rs: macro argument mismatch',
    'accessor bypass': 'lib.rs::invented_bypass: bypasses private observation representation',
    'exception leakage': 'lib.rs::invented_registry: undeclared package-registry exception',
    'new undeclared accessor': "lib.rs::check_custom_xml: declared collections differ from bounded accesses: declared=['access.into_complete_set*2', 'access.missing*1', 'field.content_types*1', 'field.contexts*2', 'parser.parse_attached_schemas*1', 'parser.parse_custom_xml_schemas*1', 'type.CompleteSet*1', 'type.HashSet*3', 'type.Observed*2', 'type.Vec*3'], used=['access.into_complete_set*2', 'access.missing*1', 'access.retain_budget*1', 'field.content_types*1', 'field.contexts*2', 'parser.parse_attached_schemas*1', 'parser.parse_custom_xml_schemas*1', 'type.CompleteSet*1', 'type.HashSet*3', 'type.Observed*2', 'type.Vec*3']",
    'raw membership bypass': 'lib.rs::check_custom_xml: raw membership raw bypasses CompleteSet or undeclared structural scope',
    'raw absence difference': 'lib.rs::invented_absence: raw absence difference bypasses CompleteSet',
    'destructured package read': 'lib.rs: unrecognized pattern: Package { entries : items , .. }',
    'module registry alias and method pointer': 'lib.rs: module-scope package-registry aliases/queries are unsupported',
    'destructured parameter read': 'lib.rs: unrecognized pattern: Package { entries : items , .. }',
    'destructured match read': 'lib.rs: unrecognized pattern: Package { entries : items , .. }',
    'destructured for read': 'lib.rs: unrecognized pattern: Package { entries : items , .. }',
    'immediately invoked destructured closure': 'lib.rs: unrecognized pattern: Package { entries : items , .. }',
    'let-bound destructured closure': 'lib.rs: unrecognized pattern: Package { entries : items , .. }',
    'const fn-pointer destructured closure': 'lib.rs: unrecognized pattern: Package { entries : items , .. }',
    'closure argument with nested pattern': 'lib.rs: unrecognized pattern: Package { entries : items , .. }',
    'returned closure with later parameter': 'lib.rs: unrecognized pattern: Package { ref entries , .. }',
    'static fn-pointer destructured closure': 'lib.rs: unrecognized pattern: crate :: package :: Package { entries : items , .. }',
    'array-element destructured closure': 'lib.rs: unrecognized pattern: Package { entries : _ , .. }',
    'async destructured closure': 'lib.rs: unrecognized pattern: Package { entries , .. }',
    'nested struct closure pattern': 'lib.rs: unrecognized pattern: Wrapper { inner : Package { entries : items , .. } }',
    'closure pattern after associated-type constraint': 'lib.rs: unrecognized pattern: Package { entries , .. }',
    'closure pattern with attributes and comments': 'lib.rs: unrecognized pattern: Package { entries , .. }',
    'destructured closure returning adjacent closure': 'lib.rs: unrecognized pattern: Package { entries , .. }',
    'adjacent inner destructured closure': 'lib.rs: unrecognized pattern: Package { entries , .. }',
    'closure with parenthesized or-pattern': 'lib.rs: unrecognized pattern: Package { entries , .. }',
    'closure with generic struct path': 'lib.rs: unrecognized pattern: Package :: < Vec < u8 > > { entries , .. }',
    'closure with qualified struct path': 'lib.rs: unrecognized pattern: < Container as Trait > :: Package { entries , .. }',
    'closure with Unicode identifier continuation': 'lib.rs: unrecognized pattern: Packagé { entries , .. }',
    'closure with nested block comment': 'lib.rs: unrecognized pattern: Package { entries , .. }',
    'module registry type alias': 'lib.rs: module-scope package-registry aliases/queries are unsupported',
    'module registry method pointer': 'lib.rs::<initializer QUERY>: undeclared package-registry exception',
    'delta16 destructuring assignment': 'lib.rs: unrecognized assignment target: Package { entries : items , .. }',
    'delta16 parenthesized destructuring assignment': 'lib.rs: unrecognized assignment target: (Package { entries : items , .. })',
    'delta16 macro-produced closure pattern': 'lib.rs: unrecognized pattern: package_pattern ! (items)',
    'delta16 raw field read': "lib.rs::unregistered_read: bounded consumption has no observation contract: ['field.entries*1']",
    'delta16 raw registry method': 'ownership.rs::unregistered_registry: undeclared package-registry exception',
    'delta16 module callback body': "lib.rs::<initializer UNREGISTERED_READ>: bounded consumption has no observation contract: ['field.entries*1']",
    'static callback body': "lib.rs::<initializer UNREGISTERED_READ>: bounded consumption has no observation contract: ['field.entries*1']",
    'raw private representation': 'lib.rs::invented: bypasses private observation representation',
    'raw accessor': "lib.rs::invented: bounded consumption has no observation contract: ['access.prefix*1']",
    'raw registry type alias': 'lib.rs: module-scope package-registry aliases/queries are unsupported',
    'raw registry function name': 'ownership.rs::unregistered_registry: undeclared package-registry exception',
    'registry in representation provider': 'observed.rs::hidden: undeclared package-registry exception',
    'unsupported union item': 'lib.rs: unrecognized item: union Unsupported { field : usize }',
    'unsupported trait body': 'lib.rs: unrecognized item: trait Hidden { fn read (pkg : & Package) -> usize { pkg . entries . len () } }',
    'unsupported foreign item': 'lib.rs: unrecognized item: unsafe extern "C" { fn hidden () ; }',
    'unsupported production module': 'lib.rs: unrecognized item: mod hidden { fn read (pkg : & super :: Package) -> usize { pkg . entries . len () } }',
    'unsupported attribute macro': 'lib.rs: unrecognized attribute: # [hidden]',
    'unsupported pattern macro in binding': 'lib.rs: unrecognized pattern: hidden ! (items)',
    'unsupported pattern macro in parameter': 'lib.rs: unrecognized pattern: hidden ! (items)',
    'unsupported pattern macro in match': 'lib.rs: unrecognized pattern: hidden ! (items)',
    'unsupported pattern macro in assignment': 'lib.rs: unrecognized assignment target: hidden ! (items)',
    'unsupported expression macro': 'lib.rs: unrecognized expression/pattern macro: hidden ! (pkg . entries)',
    'unsupported macro repetition': 'lib.rs: unsupported macro matcher',
    'unsupported async body': 'lib.rs: unrecognized expression: async { pkg . entries . len () }',
    'nested closure body': "lib.rs::read: bounded consumption has no observation contract: ['field.entries*1']",
    'impl callback initializer': "lib.rs::<initializer READ>: bounded consumption has no observation contract: ['field.entries*1']",
    'enum discriminant body': "lib.rs::<structural expression>: bounded consumption has no observation contract: ['field.entries*1']",
    'type-level constant body': "lib.rs::<structural expression>: bounded consumption has no observation contract: ['field.entries*1']",
    'macro-generated consumer': "lib.rs::AuditPlaceholder: bounded consumption has no observation contract: ['field.entries*1']",
    'macro-captured collection field': "lib.rs::read: bounded consumption has no observation contract: ['field.AuditPlaceholder*1']",
    'contract macro starts emitting code': 'lib.rs: unsupported item macro expansion: expected one of: `fn`, `extern`, `use`, `static`, `const`, `unsafe`, `mod`, `type`, `struct`, `enum`, `union`, `trait`, `auto`, `impl`, `default`, `macro`, identifier, `self`, `super`, `crate`, `::`',
    'contract text in literal is not a declaration': "lib.rs::invented: bounded consumption has no observation contract: ['field.entries*1']",
    'standard macro shadow hides consuming expansion': 'lib.rs: standard expression macro shadowing is outside the closed grammar',
    'standard macro import shadow': 'lib.rs: unrecognized macro-shadowing import: format',
    'standard macro alias shadow': 'lib.rs: unrecognized macro-shadowing import: hidden as matches',
    'glob import could hide standard macro shadow': 'lib.rs: unrecognized glob import: *',
    'attribute macro on item invocation': 'scan.rs: unrecognized attribute: # [hidden]',
    'attribute macro on definition': 'scan.rs: unrecognized attribute: # [hidden]',
    'external module without supplied source': 'lib.rs: external module hidden has no supplied audited source or explicit excluded table/test/policy source',
    'Unicode combining collection field': "lib.rs::hidden: bounded consumption has no observation contract: ['field.fresh́*1']",
    'Unicode combining membership receiver': 'lib.rs::hidden: raw membership fresh́ bypasses CompleteSet or undeclared structural scope',
    'Unicode combining parser identifier': "lib.rs::hidden: bounded consumption has no observation contract: ['parser.parse_fresh́*1']",
    'undeclared representation consumer': 'observed.rs::read: representation contract differs or is missing',
    'representation membership bypass': 'observed.rs::missing: representation contract differs or is missing',
    'R18 obsolete Option absence': 'lib.rs::check_rels: unsupported package Resolution operation; match One/Absent/Unknown/Ambiguous explicitly',
    'R18 raw iterator absence': 'package.rs::unregistered_absence: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'R18 contracted raw iterator absence': 'package.rs::unregistered_absence: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'R18 helper-mediated absence': 'lib.rs::unregistered_absence: unsupported package Resolution operation; match One/Absent/Unknown/Ambiguous explicitly',
    'R18 raw slice alias': 'package.rs::unregistered_absence: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'R18 fabricated absence': 'package.rs::invented: unauthorized literal Resolution::Absent construction; use discovered with package loss evidence',
    'R18 fabricated completeness': 'package/authority.rs::canonical_entry: literal true is not package completeness evidence',
    'R18 Unknown-or-Absent': 'lib.rs::check_rels: absence polarity: package lookup Unknown must have an explicit separate unguarded arm; catch-all/Absent collapse is forbidden',
    'R18 missing Unknown': 'lib.rs::check_rels: package Resolution match must explicitly cover One, Absent, Unknown and Ambiguous',
    'R18 direct state deletion': 'package/authority.rs::has_unique_rels_owner: entry-loss predicate differs from its named conservative/lookup contract',
    'R18 direct state negation': 'package/authority.rs::has_unique_rels_owner: entry-loss predicate differs from its named conservative/lookup contract',
    'R18 discovery complete deletion': 'package/authority.rs::ownership_discovery_complete: entry-loss predicate differs from its named conservative/lookup contract',
    'R18 discovery complete negation': 'package/authority.rs::ownership_discovery_complete: entry-loss predicate differs from its named conservative/lookup contract',
    'R18 reader assembly limit inversion': 'package/authority.rs::read_zip_entries: entry-loss predicate differs from its named conservative/lookup contract',
    'R18 canonical external call': 'package.rs::invented: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'R18 helper alias/value canonical_entry/hidden_lookup': "lib.rs::unregistered_absence: bounded consumption has no observation contract: ['lookup.canonical_entry*1']",
    'R18 helper alias/value canonical_entry/package::canonical_entry': "lib.rs::unregistered_absence: bounded consumption has no observation contract: ['lookup.canonical_entry*1']",
    'R18 helper alias/value entry_by_name/hidden_lookup': "lib.rs::unregistered_absence: bounded consumption has no observation contract: ['lookup.entry_by_name*1']",
    'R18 helper alias/value entry_by_name/package::entry_by_name': "lib.rs::unregistered_absence: bounded consumption has no observation contract: ['lookup.entry_by_name*1']",
    'R18 helper alias/value content_unavailable/hidden_lookup': "lib.rs::unregistered_absence: bounded consumption has no observation contract: ['lookup.content_unavailable*1']",
    'R18 helper alias/value content_unavailable/package::content_unavailable': "lib.rs::unregistered_absence: bounded consumption has no observation contract: ['lookup.content_unavailable*1']",
    'R18 retained prefix !Self::prefix(self).contains(key)': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 retained prefix Self::prefix(self).contains(key) == false': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 retained prefix !Self::prefix(self).iter().any(|candidate| candidate == key)': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 retained prefix matches!(Self::prefix(self).contains(key), false)': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 retained prefix match Self::prefix(self).contains(key) { false => true, true => false }': 'lib.rs::unregistered_absence: boolean membership match on retained prefix requires CompleteSet',
    'R18 retained prefix !<Self>::prefix(self).contains(key)': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 retained prefix <Self>::prefix(self).contains(key) == false': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 retained prefix !<Self>::prefix(self).iter().any(|candidate| candidate == key)': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 retained prefix matches!(<Self>::prefix(self).contains(key), false)': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 retained prefix match <Self>::prefix(self).contains(key) { false => true, true => false }': 'lib.rs::unregistered_absence: boolean membership match on retained prefix requires CompleteSet',
    'R18 retained prefix !<Observed<HashSet<String>>>::prefix(self).contains(key)': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 retained prefix <Observed<HashSet<String>>>::prefix(self).contains(key) == false': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 retained prefix !<Observed<HashSet<String>>>::prefix(self).iter().any(|candidate| candidate == key)': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 retained prefix matches!(<Observed<HashSet<String>>>::prefix(self).contains(key), false)': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 retained prefix match <Observed<HashSet<String>>>::prefix(self).contains(key) { false => true, true => false }': 'lib.rs::unregistered_absence: boolean membership match on retained prefix requires CompleteSet',
    'R18 accessor function binding Self::prefix': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 accessor function binding HiddenDefinitions::prefix': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 aliased UFCS': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 local prefix with exact original contract': 'lib.rs::special_notes: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 retained map get absence': 'lib.rs::unregistered_absence: negative retained-prefix membership requires CompleteSet, regardless of contract or local binding',
    'R18 unauthorized ContentTypes reader serde::Serialize': 'package.rs::ContentTypes: unauthorized reader derive serde::Serialize or changed representation/DTO field shape',
    'R18 unauthorized ContentTypes reader serde::Deserialize': 'package.rs::ContentTypes: unauthorized reader derive serde::Deserialize or changed representation/DTO field shape',
    'R18 unauthorized ContentTypes reader Debug': 'package.rs::ContentTypes: unauthorized reader derive Debug or changed representation/DTO field shape',
    'R18 renamed reader derive': 'package.rs::ContentTypes: unauthorized reader derive serde::Serialize or changed representation/DTO field shape',
    'R18 unauthorized reader on DTO': 'lib.rs::Finding: unauthorized reader derive serde::Deserialize or changed representation/DTO field shape',
    'R18 registry fields added to allowed DTO': 'lib.rs::Finding: unauthorized reader derive Debug or changed representation/DTO field shape',
    'R18 reader allowance cannot transfer into a function scope': 'lib.rs::<function unregistered_nested_reader>::Limits: unauthorized reader derive Debug or changed representation/DTO field shape',
    'R18 same-named DTO in another module': 'package.rs::Finding: unauthorized reader derive Debug or changed representation/DTO field shape',
    'R18 unsupported qualified env macro': 'lib.rs: unrecognized expression/pattern macro: std :: env ! ("X")',
    'seam/other-macro-path (R18 argument footprint)': "lib.rs::unregistered_read: bounded consumption has no observation contract: ['field.entries*2']",
    'R18 qualified consuming macro arguments': "lib.rs::unregistered_read: bounded consumption has no observation contract: ['field.entries*1']",
    'R18 standard namespace import shadow': 'lib.rs: unrecognized macro-shadowing import: external as std',
    'R18 derive outside type context': 'lib.rs: derive is permitted only on a recorded struct/enum, never a function, field or other attribute context',
    'R18 serde field attribute outside policy': 'lib.rs: unrecognized attribute: # [serde (skip)]',
    'R18 inline outside closed options': 'lib.rs: unrecognized inline attribute: # [inline (sometimes)]',
    'R18 contracted retained get equality absence': 'lib.rs::unregistered_absence: unmodeled membership boolean comparison requires CompleteSet',
    'R18 local Resolution matches else collapse': 'lib.rs::check_rels: absence polarity: package lookup if-let/matches else collapse is unsupported; use explicit Resolution arms',
    'R18 Resolution parameter collapse Resolution<String>': 'lib.rs::unregistered_resolution_absence: absence polarity: package lookup Unknown must have an explicit separate unguarded arm; catch-all/Absent collapse is forbidden',
    'R18 Resolution parameter collapse HiddenResolution': 'lib.rs::unregistered_resolution_absence: absence polarity: package lookup Unknown must have an explicit separate unguarded arm; catch-all/Absent collapse is forbidden',
    'R18 Resolution Self collapse': 'resolution.rs::unregistered_resolution_absence: absence polarity: package lookup Unknown must have an explicit separate unguarded arm; catch-all/Absent collapse is forbidden',
    'R18 aliased bool cannot launder raw absence': 'package.rs::unregistered_return_alias: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'R18 opaque function cannot collapse package Resolution': 'lib.rs::check_rels: absence polarity: package Resolution must be matched or locally bound; unmodeled callable/argument flow is forbidden',
}

def inventory_check(actual, expected, kind):
    counts = Counter(iter(actual))
    missing = sorted(set(expected)-counts.keys())
    extra = sorted(counts.keys()-set(expected))
    repeated = sorted(label for label, count in counts.items() if count != 1)
    if missing or extra or repeated:
        raise ValueError(f'{kind} inventory differs: missing={missing}; extra={extra}; repeated={repeated}')


def inventory_digest():
    return hashlib.sha256(('\n'.join(sorted(MUTATION_INVENTORY))+'\n').encode()).hexdigest()


def checked_mutations():
    mutations = mutation_cases()
    inventory_check(mutations, MUTATION_INVENTORY, 'mutation')
    inventory_check(EXPECTED_REJECTIONS, MUTATION_INVENTORY, 'expected rejection')
    if len(MUTATION_INVENTORY) != 140 or inventory_digest() != 'cb823adedb87fc9ba64516406abdf954635f7579ed2e695ae42599fcbd7f51d7':
        raise ValueError('pinned round-18 mutation inventory changed')
    return mutations


def _raise_walk_error(err):
    raise err


def _is_broken_symlink_errno(err):
    return err.errno in (errno.ENOENT, errno.ELOOP, errno.ENOTDIR)


def _is_valid_utf8_path(text):
    try:
        text.encode('utf-8')
        return True
    except UnicodeEncodeError:
        return False


def _restore_tree_permissions_best_effort(root):
    if os.name == 'nt':
        return
    stack = [Path(root)]
    while stack:
        cur = stack.pop()
        try:
            st = os.lstat(cur)
        except OSError:
            continue
        if not stat.S_ISDIR(st.st_mode):
            continue
        mode = stat.S_IMODE(st.st_mode)
        if (mode & 0o700) != 0o700:
            try:
                os.chmod(cur, mode | 0o700)
            except OSError:
                continue
        try:
            with os.scandir(cur) as entries:
                for entry in entries:
                    try:
                        if not entry.is_symlink() and entry.is_dir(follow_symlinks=False):
                            stack.append(Path(entry.path))
                    except OSError:
                        pass
        except OSError:
            pass


def _copy_regular_bytes_writable(src_path, dst_path, *, allow_unreadable_non_rs=False):
    try:
        data = src_path.read_bytes()
    except PermissionError:
        if allow_unreadable_non_rs and src_path.suffix.lower() != '.rs':
            dst_path.write_bytes(b'')
            return
        raise
    dst_path.write_bytes(data)


def copy_tree_for_e2e(src_root, dst_root, *, ignore_names=(), allow_unreadable_non_rs=False):
    # Iterative tree copy for self-test isolation:
    # - Validates `src_root` is a directory (following symlinks on the root itself).
    # - Creates all copied directories and regular files with fresh default writable permissions
    #   (never inheriting read-only 0444/0555 modes from the source tree).
    # - Snapshots live regular-file symlinks (relative, absolute, or multi-hop) as writable
    #   regular files so relative links whose targets live outside the copied root never turn
    #   dangling, and mutations in the temp copy can never escape to external files.
    # - Preserves genuinely dangling symlinks, symlink cycles, directory symlinks (without
    #   recursing), and symlinks to special files verbatim.
    # - Never opens FIFOs, sockets, or device nodes (preserving extra-file occupancy safely).
    src_root = Path(src_root)
    dst_root = Path(dst_root)
    root_stat = os.stat(src_root, follow_symlinks=True)
    if not stat.S_ISDIR(root_stat.st_mode):
        raise NotADirectoryError(errno.ENOTDIR, os.strerror(errno.ENOTDIR), str(src_root))
    ignored = frozenset(ignore_names)
    dst_root.mkdir(parents=True, exist_ok=True)
    queue = deque([(src_root, dst_root)])
    while queue:
        cur_src, cur_dst = queue.popleft()
        with os.scandir(cur_src) as scan:
            entries = sorted(scan, key=lambda e: e.name)
        for entry in entries:
            if entry.name in ignored:
                continue
            src_path = cur_src / entry.name
            dst_path = cur_dst / entry.name
            if entry.is_symlink():
                try:
                    target_stat = os.stat(src_path, follow_symlinks=True)
                    is_live_reg = stat.S_ISREG(target_stat.st_mode)
                except OSError as err:
                    if _is_broken_symlink_errno(err):
                        is_live_reg = False
                    else:
                        raise
                if is_live_reg:
                    _copy_regular_bytes_writable(
                        src_path, dst_path, allow_unreadable_non_rs=allow_unreadable_non_rs,
                    )
                else:
                    os.symlink(os.readlink(src_path), dst_path)
            else:
                st = os.lstat(src_path)
                if stat.S_ISDIR(st.st_mode):
                    dst_path.mkdir()
                    queue.append((src_path, dst_path))
                elif stat.S_ISREG(st.st_mode):
                    _copy_regular_bytes_writable(
                        src_path, dst_path, allow_unreadable_non_rs=allow_unreadable_non_rs,
                    )
                else:
                    # FIFO, Unix socket, or device node: never open; preserve extra-file occupancy.
                    if hasattr(os, 'symlink'):
                        os.symlink('.nonexistent-special-file', dst_path)
                    elif src_path.suffix.lower() != '.rs':
                        dst_path.write_bytes(b'')


def scan_src_inventory(src_root):
    src_root = Path(src_root)
    root_stat = os.stat(src_root, follow_symlinks=True)
    if not stat.S_ISDIR(root_stat.st_mode):
        raise NotADirectoryError(errno.ENOTDIR, os.strerror(errno.ENOTDIR), str(src_root))
    sources = {}
    source_dirs = set()
    extra_files = set()
    # Single non-following, fail-closed walk:
    # - Unreadable/unsearchable directories raise via `onerror=_raise_walk_error` / `PermissionError`.
    # - Directories named `*.rs` are traversed as dirs (never read as text).
    # - Directory symlinks are never followed and are recorded in `extra_files` (so they stay
    #   occupied and cannot satisfy `..` traversal).
    # - Dangling symlinks, symlink cycles, and special files (FIFO/socket/device) are recorded in
    #   `extra_files` without opening their targets.
    # - Both `.rs` and uppercase `.RS` live regular files (and live symlinks to regular files) are
    #   audited as Rust sources.
    for dirpath, dirnames, filenames in os.walk(src_root, onerror=_raise_walk_error, followlinks=False):
        dirnames.sort()
        filenames.sort()
        cur = Path(dirpath)
        real_dirs = []
        for dn in dirnames:
            entry = cur / dn
            rel = entry.relative_to(src_root).as_posix()
            valid_utf8 = _is_valid_utf8_path(rel)
            if entry.is_symlink():
                if valid_utf8:
                    extra_files.add(rel)
            else:
                if valid_utf8:
                    source_dirs.add(rel)
                real_dirs.append(dn)
        dirnames[:] = real_dirs
        for fn in filenames:
            entry = cur / fn
            rel = entry.relative_to(src_root).as_posix()
            try:
                st = os.stat(entry, follow_symlinks=True)
                is_reg_file = stat.S_ISREG(st.st_mode)
            except OSError as err:
                if _is_broken_symlink_errno(err):
                    is_reg_file = False
                else:
                    raise
            if entry.suffix.lower() == '.rs' and is_reg_file:
                if not _is_valid_utf8_path(rel):
                    raise ValueError(f'non-UTF-8 Rust source path under src/: {os.fsencode(rel)!r}')
                try:
                    sources[rel] = entry.read_text(encoding='utf-8')
                except UnicodeDecodeError as err:
                    raise ValueError(f'{rel}: source file is not valid UTF-8: {err}') from err
            elif _is_valid_utf8_path(rel):
                extra_files.add(rel)
    return sources, frozenset(source_dirs), frozenset(extra_files)


def occupied_inventory_paths(sources, *, dirs=(), extra_files=(), extra_reserved=()):
    tree = PathTree(files=set(sources) | set(extra_files), dirs=dirs)
    return tree.files | tree.dirs | frozenset(extra_reserved)


def write_new_text(path, content):
    with Path(path).open('x', encoding='utf-8') as handle:
        handle.write(content)


def choose_unused_ident(
    base,
    occupied,
    *,
    prefixes=('',),
    sources=None,
    mod_files=(),
    reserved=(),
    suffix='',
    fs_root=None,
):
    occupied_folded = frozenset(p.casefold() for p in occupied)
    reserved_exact = frozenset(reserved)
    reserved_folded = frozenset(r.casefold() for r in reserved_exact)
    root_path = Path(fs_root) if fs_root is not None else None

    def is_free(name):
        if name in reserved_exact or name.casefold() in reserved_folded:
            return False
        for prefix in prefixes:
            rel = f'{prefix}/{name}' if prefix else name
            rel_rs = f'{rel}.rs'
            if (
                rel in occupied
                or rel_rs in occupied
                or rel.casefold() in occupied_folded
                or rel_rs.casefold() in occupied_folded
            ):
                return False
            if root_path is not None and (
                os.path.lexists(root_path / rel)
                or os.path.lexists(root_path / rel_rs)
            ):
                return False
        if sources is not None:
            pattern = rf'\bmod\s+(?:r#)?{re.escape(name)}\b'
            for src_file in mod_files:
                if re.search(pattern, sources[src_file]):
                    return False
        return True

    candidate = f'{base}{suffix}'
    index = 0
    while not is_free(candidate):
        index += 1
        candidate = f'{base}_{index}{suffix}'
    return candidate


def reject_mutation(sources, label, case, *, dirs=(), extra_files=(), src_root=None):
    name, mutation = case
    expected = EXPECTED_REJECTIONS[label]
    if label == 'external module without supplied source':
        occupied = occupied_inventory_paths(
            sources, dirs=dirs, extra_files=extra_files, extra_reserved=EXCLUDED_SOURCES,
        )
        missing_mod = choose_unused_ident(
            'hidden', occupied, prefixes=('',), sources=sources, mod_files=('lib.rs',), fs_root=src_root,
        )
        if missing_mod != 'hidden':
            mutation = lambda s, mod_name=missing_mod: s + f'\nmod {mod_name};'
            expected = expected.replace('external module hidden ', f'external module {missing_mod} ', 1)
    changed=dict(sources); changed[name]=mutation(changed[name])
    if changed[name] == sources[name]:
        raise ValueError('mutation did not change source: '+label)
    try:
        declarations(changed, dirs=dirs, extra_files=extra_files)
    except ValueError as error:
        message = str(error).splitlines()[0] if str(error) else ''
        if not message.strip():
            raise ValueError('mutation has no rejection message: '+label)
        if message != expected:
            raise ValueError(f'mutation rejected with unexpected diagnostic for {label}: got {message!r}, expected {expected!r}')
        return dict(label=label, message=message)
    raise ValueError('audit accepted mutation: '+label)


def accept_control(label, case, rows, *, dirs=(), extra_files=()):
    changed, presence = case
    actual = declarations(changed, dirs=dirs, extra_files=extra_files)
    if presence:
        assert len(actual) == len(rows)+1, label
        assert next(r for r in actual if r['helper'] == 'lib.rs::declared_presence')['collections'] == 'access.prefix*1', label
    else:
        assert actual == rows, label


def check_controls(controls, rows, *, dirs=(), extra_files=()):
    for label, case in controls.items():
        accept_control(label, case, rows, dirs=dirs, extra_files=extra_files)


def checked_controls(sources):
    controls=positive_cases(sources)
    inventory_check(controls, POSITIVE_INVENTORY, 'positive control')
    if len(POSITIVE_INVENTORY) != 32:
        raise ValueError('pinned round-18 positive-control count changed')
    return controls


def shard_cases(mutations, controls):
    return [('mutation', label) for label in mutations] + [('positive', label) for label in controls]


def artifact_self_test():
    # No assumption about hyphens, hashes, profiles, targets or a deps directory.
    for name in ('observation_recognizer-1111111111111111', 'observation_recognizer',
                 'observation-recognizer'):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)
            manifest=root/'Cargo.toml'
            binary=root/'custom-target/profile'/(name+('.exe' if os.name=='nt' else ''))
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b'fresh build')
            private=root/'private'; private.mkdir()
            stale=binary.parent/'stale'; stale.write_bytes(b'old build')
            item=dict(reason='compiler-artifact', manifest_path=str(manifest),
                      target=dict(name='observation-recognizer', kind=['bin']),
                      executable=str(binary))
            output=json.dumps(item)
            selected=recognizer_binary(recognizer_artifact(output, manifest), private)
            assert selected.parent==private
            binary.unlink()
            assert selected.read_bytes()==b'fresh build', 'private image depends on Cargo alias'
            for bad in ('', json.dumps(dict(item, executable=None)),
                        json.dumps(dict(item, manifest_path=str(root/'other/Cargo.toml'))),
                        output+'\n'+json.dumps(dict(item, executable=str(stale)))):
                try:
                    recognizer_artifact(bad, manifest)
                except ValueError:
                    pass
                else:
                    raise AssertionError('missing or ambiguous Cargo artifact was accepted')


def case_pool(rows, mutations, controls, jobs, timings):
    # Fresh interpreters own their recognizer pipes and content-addressed caches.
    # Files prevent blocked children; stdin carries only the parent's verified rows.
    cases=shard_cases(mutations, controls)
    with ExitStack() as stack:
        children=[]
        try:
            for index in range(jobs):
                stdin=stack.enter_context(tempfile.TemporaryFile(mode='w+t', encoding='utf-8'))
                json.dump(rows, stdin); stdin.seek(0)
                stdout=stack.enter_context(tempfile.TemporaryFile(mode='w+t', encoding='utf-8'))
                stderr=stack.enter_context(tempfile.TemporaryFile(mode='w+t', encoding='utf-8'))
                command=[sys.executable, str(Path(__file__).resolve()), '--self-test',
                         '--shard', f'{index}/{jobs}', '--no-verify']
                if timings: command.append('--timings')
                process=subprocess.Popen(command, stdin=stdin, stdout=stdout, stderr=stderr)
                children.append((index, process, stdout, stderr))
            results=[]
            for index, process, stdout, stderr in children:
                code=process.wait()
                stdout.seek(0); stderr.seek(0)
                output=stdout.read(); errors=stderr.read()
                if code:
                    raise ValueError(f'shard {index}/{jobs} failed (exit {code}):\n{errors}\n{output}')
                shard=[]
                for line in output.splitlines():
                    item=json.loads(line)
                    if (not isinstance(item, dict) or set(item) != {'kind','label','message'}
                            or not isinstance(item['kind'], str) or item['kind'] not in {'mutation','positive'}
                            or not isinstance(item['label'], str) or not isinstance(item['message'], str)
                            or not item['message'].strip() or len(item['message'].splitlines()) != 1
                            or (item['kind'] == 'positive' and item['message'] != 'accepted')):
                        raise ValueError(f'shard {index}/{jobs} emitted an invalid rejection/control: {line}')
                    shard.append(item)
                inventory_check(((r['kind'],r['label']) for r in shard), cases[index::jobs], f'shard {index}/{jobs}')
                if timings:
                    count=sum(r['kind']=='mutation' for r in shard)
                    print(f'shard {index}/{jobs}: {count} mutations; {len(shard)-count} positive controls\n{errors}', file=sys.stderr)
                results.extend(shard)
            rejected=[r for r in results if r['kind']=='mutation']
            accepted=[r for r in results if r['kind']=='positive']
            inventory_check((r['label'] for r in rejected), MUTATION_INVENTORY, 'merged mutation')
            inventory_check((r['label'] for r in accepted), POSITIVE_INVENTORY, 'merged positive control')
            return {r['label']: r for r in rejected}
        finally:
            # A failed control or child cannot leave orphaned workers/recognizers running.
            for _, process, _, _ in children:
                if process.poll() is None: process.terminate()
            for _, process, _, _ in children:
                process.wait()


def ident_fs_collision_self_test():
    # Verify choose_unused_ident respects on-disk path identity (directories,
    # files, symlinks, and case aliases on case-insensitive volumes) alongside
    # the combined inventory, and write_new_text refuses to overwrite aliases.
    with tempfile.TemporaryDirectory(prefix='wordcraft-validate-ident-') as directory:
        root = Path(directory)
        (root / 'Outer').mkdir()
        write_new_text(root / 'Outer/README.md', 'real dir\n')
        write_new_text(root / 'Shared.rs', '// keep original\n')
        (root / 'Outer_empty_e2e').mkdir()
        write_new_text(root / 'Outer_empty_e2e/README.md', 'real empty dir\n')
        write_new_text(root / 'Shared_empty_e2e.rs', '// keep empty\n')
        (root / 'package').mkdir()
        (root / 'package/Outer_probe').mkdir()
        write_new_text(root / 'package/Outer_probe/README.md', 'real nested dir\n')
        write_new_text(root / 'outer_1', 'regular file collision\n')
        (root / 'shared_1').mkdir()
        write_new_text(root / 'shared_1/note.txt', 'dir collision\n')
        if hasattr(os, 'symlink'):
            try:
                os.symlink(root / 'nonexistent_target', root / 'broken_link')
            except OSError:
                pass

        # Empty string inventory proves fs_root lexists checks detect on-disk
        # collisions independently of string sets.
        empty_occupied = frozenset()
        try:
            write_new_text(root / 'outer_1', 'overwrite attempt\n')
        except FileExistsError:
            pass
        else:
            raise AssertionError('write_new_text overwrote existing file outer_1')
        assert (root / 'outer_1').read_text() == 'regular file collision\n'

        if os.path.lexists(root / 'outer'):
            assert choose_unused_ident('outer', empty_occupied, fs_root=root) == 'outer_2'
            assert choose_unused_ident('shared', empty_occupied, fs_root=root) == 'shared_2'
            assert choose_unused_ident('outer_empty_e2e', empty_occupied, fs_root=root) == 'outer_empty_e2e_1'
            assert choose_unused_ident('shared_empty_e2e', empty_occupied, fs_root=root) == 'shared_empty_e2e_1'
            assert (
                choose_unused_ident('outer_probe', empty_occupied, prefixes=('package',), fs_root=root)
                == 'outer_probe_1'
            )
            try:
                write_new_text(root / 'shared.rs', '')
            except FileExistsError:
                pass
            else:
                raise AssertionError('write_new_text silently reused case-aliased Shared.rs')
            assert (root / 'Shared.rs').read_text() == '// keep original\n'

        assert choose_unused_ident('outer_1', empty_occupied, fs_root=root) == 'outer_1_1'
        assert choose_unused_ident('shared_1', empty_occupied, fs_root=root) == 'shared_1_1'
        if os.path.lexists(root / 'broken_link'):
            assert choose_unused_ident('broken_link', empty_occupied, fs_root=root) == 'broken_link_1'

        inv_occupied = occupied_inventory_paths(
            {'Shared.rs': ''}, dirs=('Outer',), extra_files=('Outer/README.md',),
        )
        assert choose_unused_ident('outer', inv_occupied) == 'outer_1'
        assert choose_unused_ident('shared', inv_occupied) == 'shared_1'

        final_outer = choose_unused_ident('outer', inv_occupied, fs_root=root)
        (root / final_outer).mkdir()
        write_new_text(root / final_outer / 'README.md', '')
        final_shared = choose_unused_ident('shared', inv_occupied, reserved={final_outer}, fs_root=root)
        write_new_text(root / f'{final_shared}.rs', '')
        assert (root / 'Outer/README.md').read_text(encoding='utf-8') == 'real dir\n'
        assert (root / 'Shared.rs').read_text(encoding='utf-8') == '// keep original\n'


def scan_inventory_and_symlink_self_test():
    # Verify scan_src_inventory and copy_tree_for_e2e across the full filesystem-semantics matrix:
    # directories named `*.rs`, symlinks (file/dir x relative/absolute/multi-hop x live/dangling/
    # cyclic x root/depth), permission modes (0444 files, 0555 dirs, 0000/0444 fail-closed),
    # uppercase `.RS`, Unicode/hidden/non-UTF-8, special files (FIFO/socket/devnull), hardlinks,
    # deep nesting, long names, and empty/missing/file-as-dir roots.
    with tempfile.TemporaryDirectory(prefix='wordcraft-validate-scan-') as directory:
        base = Path(directory)
        fixtures = base / 'fixtures'
        fixtures.mkdir()
        write_new_text(fixtures / 'external_tests.rs', '// external live relative target\n')
        write_new_text(fixtures / 'abs_target.rs', '// absolute live target\n')
        root = base / 'src'
        root.mkdir()
        write_new_text(root / 'lib.rs', 'pub fn ok() {}\n')
        write_new_text(root / 'Upper_Case.RS', 'pub fn upper() {}\n')
        write_new_text(root / 'naïve_café.rs', 'pub fn unicode_ok() {}\n')
        write_new_text(root / 'my file #1.rs', 'pub fn space_ok() {}\n')
        write_new_text(root / '.hidden_mod.rs', 'pub fn hidden_ok() {}\n')
        write_new_text(root / '.DS_Store', 'finder')
        (root / '.hidden_dir').mkdir()
        write_new_text(root / '.hidden_dir/sub.rs', 'pub fn hidden_dir_ok() {}\n')
        (root / 'blob.bin').write_bytes(b'\xff\xfe\x00\x01')
        write_new_text(root / 'empty_file.rs', '')
        (root / 'dir_mod.rs').mkdir()
        write_new_text(root / 'dir_mod.rs/inner.rs', 'pub fn inner() {}\n')
        (root / 'pkg').mkdir()
        write_new_text(root / 'pkg/note.txt', 'hello\n')

        # Deep nesting (25 levels) and long filename (200 chars).
        deep = root
        for level in range(25):
            deep = deep / f'd{level}'
        deep.mkdir(parents=True)
        write_new_text(deep / 'deep.rs', 'pub fn deep_ok() {}\n')
        long_rs_name = ('long_probe_' * 17) + '.rs'
        write_new_text(root / long_rs_name, 'pub fn long_ok() {}\n')

        # Hardlink isolation.
        hard_peer = fixtures / 'hard_peer.rs'
        write_new_text(hard_peer, '// hard peer\n')
        hard_in_src = root / 'hard_linked.rs'
        os.link(hard_peer, hard_in_src)

        symlinks_created = False
        if hasattr(os, 'symlink'):
            try:
                os.symlink(Path('../fixtures/external_tests.rs'), root / 'external_tests.rs')
                os.symlink(Path('external_tests.rs'), root / 'hop_external.rs')
                os.symlink(fixtures / 'abs_target.rs', root / 'abs_link.rs')
                os.symlink(root / 'nonexistent.rs', root / 'dangling.rs')
                os.symlink(root / 'nonexistent', root / 'broken_link')
                os.symlink(Path('.'), root / 'loop_dir')
                os.symlink(Path('pkg'), root / 'dir_link')
                os.symlink(Path('pkg'), root / 'dir_link.rs')
                os.symlink(Path('cycle_b.rs'), root / 'cycle_a.rs')
                os.symlink(Path('cycle_a.rs'), root / 'cycle_b.rs')
                os.symlink(Path('lib.rs'), root / 'file_link.rs')
                if Path('/dev/null').exists():
                    os.symlink(Path('/dev/null'), root / 'devnull.rs')
                symlinks_created = True
            except OSError:
                pass

        # Real special files on Unix: FIFO and Unix domain socket.
        has_fifo = False
        has_sock = False
        short_sock_path = None
        sock_obj = None
        if os.name != 'nt':
            if hasattr(os, 'mkfifo'):
                try:
                    os.mkfifo(root / 'pipe_probe.rs')
                    has_fifo = True
                except OSError:
                    pass
            try:
                sock_obj = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                sock_target = root / 'sock_probe.rs'
                if len(str(sock_target).encode('utf-8')) < 96:
                    sock_obj.bind(str(sock_target))
                else:
                    short_sock_path = Path(f'/tmp/wc-py-sock-{os.getpid()}.sock')
                    if os.path.lexists(short_sock_path):
                        short_sock_path.unlink()
                    sock_obj.bind(str(short_sock_path))
                    try:
                        os.rename(short_sock_path, sock_target)
                        short_sock_path = None
                    except OSError:
                        os.symlink(short_sock_path, sock_target)
                has_sock = True
            except OSError:
                if sock_obj is not None:
                    sock_obj.close()
                    sock_obj = None

        try:
            sources, source_dirs, extra_files = scan_src_inventory(root)
            assert 'lib.rs' in sources and 'dir_mod.rs/inner.rs' in sources
            assert 'Upper_Case.RS' in sources, 'uppercase .RS file must be audited in sources'
            assert 'naïve_café.rs' in sources and 'my file #1.rs' in sources
            assert '.hidden_mod.rs' in sources and '.hidden_dir/sub.rs' in sources
            assert '.DS_Store' in extra_files and 'blob.bin' in extra_files
            assert 'empty_file.rs' in sources and sources['empty_file.rs'] == ''
            assert 'hard_linked.rs' in sources
            assert long_rs_name in sources
            assert '/'.join(f'd{i}' for i in range(25)) + '/deep.rs' in sources
            assert 'dir_mod.rs' in source_dirs and 'pkg' in source_dirs and '.hidden_dir' in source_dirs
            assert 'dir_mod.rs' not in sources
            assert 'pkg/note.txt' in extra_files
            if has_fifo:
                assert 'pipe_probe.rs' not in sources and 'pipe_probe.rs' in extra_files
            if has_sock:
                assert 'sock_probe.rs' not in sources and 'sock_probe.rs' in extra_files

            occupied = occupied_inventory_paths(sources, dirs=source_dirs, extra_files=extra_files)
            assert choose_unused_ident('dir_mod', occupied) == 'dir_mod_1'

            if symlinks_created:
                # Low 2: live relative, multi-hop, absolute, and intra-src regular file symlinks are in sources.
                assert sources['external_tests.rs'] == '// external live relative target\n'
                assert sources['hop_external.rs'] == '// external live relative target\n'
                assert sources['abs_link.rs'] == '// absolute live target\n'
                assert 'file_link.rs' in sources
                assert 'dangling.rs' not in sources and 'dangling.rs' in extra_files
                assert 'broken_link' in extra_files
                assert 'dir_link' not in source_dirs and 'dir_link' in extra_files
                assert 'dir_link.rs' not in sources and 'dir_link.rs' in extra_files
                assert 'cycle_a.rs' not in sources and 'cycle_a.rs' in extra_files
                assert 'cycle_b.rs' not in sources and 'cycle_b.rs' in extra_files
                assert 'loop_dir' not in source_dirs and 'loop_dir' in extra_files
                if Path('/dev/null').exists():
                    assert 'devnull.rs' not in sources and 'devnull.rs' in extra_files
                assert choose_unused_ident('dir_link', occupied) == 'dir_link_1'
                assert choose_unused_ident('dangling', occupied) == 'dangling_1'

                tree = PathTree(files=set(sources) | set(extra_files), dirs=source_dirs)
                for non_dir in ('dir_link', 'loop_dir', 'dangling.rs'):
                    try:
                        tree.check_dir(non_dir, f'{non_dir}/../lib.rs')
                    except ValueError as err:
                        assert f"non-directory '{non_dir}'" in str(err), f'unexpected symlink check_dir error: {err}'
                    else:
                        raise AssertionError(f'PathTree allowed .. traversal across symlink {non_dir}')

                # Symlinked `src` root (`linked_src -> src`) works identically in scan and copy.
                linked_src = base / 'linked_src'
                os.symlink(Path('src'), linked_src)
                linked_sources, linked_dirs, linked_extra = scan_src_inventory(linked_src)
                assert linked_sources == sources and linked_dirs == source_dirs and linked_extra == extra_files

            # Permission modes (0444 files + 0555 dirs): copy_tree_for_e2e produces writable copies
            # without altering source modes, snapshots live file symlinks so external relative targets
            # never go dangling, preserves genuinely dangling/dir/cyclic symlinks, and handles special files.
            if os.name != 'nt':
                os.chmod(root / 'lib.rs', 0o444)
                os.chmod(fixtures / 'external_tests.rs', 0o444)
                os.chmod(root / 'pkg', 0o555)
            try:
                copied_dir = base / 'isolated/copied_src'
                copy_tree_for_e2e(base / 'linked_src' if symlinks_created else root, copied_dir, allow_unreadable_non_rs=True)
                copied_sources, copied_dirs, copied_extra = scan_src_inventory(copied_dir)
                assert copied_sources == sources and copied_dirs == source_dirs and copied_extra == extra_files
                # Verify copied files and dirs are writable, and mutating copies leaves sources & hardlink peers intact.
                (copied_dir / 'lib.rs').write_text('pub fn mutated() {}\n', encoding='utf-8')
                (copied_dir / 'hard_linked.rs').write_text('// mutated copy\n', encoding='utf-8')
                write_new_text(copied_dir / 'pkg/new_in_copy.txt', 'ok\n')
                assert hard_peer.read_text(encoding='utf-8') == '// hard peer\n'
                if symlinks_created:
                    assert not (copied_dir / 'external_tests.rs').is_symlink(), 'live relative link must be snapshotted'
                    assert (copied_dir / 'dangling.rs').is_symlink(), 'genuinely dangling link must stay dangling'
                    assert (copied_dir / 'dir_link').is_symlink(), 'dir link must stay a symlink without recursion'
                    assert (copied_dir / 'loop_dir').is_symlink(), 'loop dir link must stay a symlink without recursion'
                    # Mutating copied lib.rs must not leak into snapshotted file_link.rs.
                    assert (copied_dir / 'file_link.rs').read_text(encoding='utf-8') == 'pub fn ok() {}\n'
                if os.name != 'nt':
                    assert stat.S_IMODE(os.lstat(root / 'lib.rs').st_mode) == 0o444
                    assert stat.S_IMODE(os.lstat(root / 'pkg').st_mode) == 0o555
            finally:
                _restore_tree_permissions_best_effort(base)
                if os.name != 'nt':
                    os.chmod(root / 'lib.rs', 0o644)
                    os.chmod(fixtures / 'external_tests.rs', 0o644)
        finally:
            if sock_obj is not None:
                sock_obj.close()
            if short_sock_path is not None and os.path.lexists(short_sock_path):
                short_sock_path.unlink()

        # Non-UTF-8 `.rs` file contents fail closed with ValueError; synthetic non-UTF-8 path check.
        bad_utf8_dir = base / 'bad_utf8_src'
        bad_utf8_dir.mkdir()
        (bad_utf8_dir / 'invalid.rs').write_bytes(b'\xff\xfe')
        try:
            scan_src_inventory(bad_utf8_dir)
        except ValueError as err:
            assert 'not valid UTF-8' in str(err), f'unexpected bad-utf8 error: {err}'
        else:
            raise AssertionError('scan_src_inventory accepted non-UTF-8 .rs file')
        assert not _is_valid_utf8_path('bad_\udcff.rs') and _is_valid_utf8_path('naïve_café.rs')

        # Missing root, regular file as root, and empty `sources` fail closed.
        try:
            scan_src_inventory(base / 'does_not_exist')
        except FileNotFoundError:
            pass
        else:
            raise AssertionError('scan_src_inventory silently succeeded on missing directory')

        file_root = base / 'not_a_dir'
        write_new_text(file_root, 'file\n')
        try:
            scan_src_inventory(file_root)
        except NotADirectoryError:
            pass
        else:
            raise AssertionError('scan_src_inventory silently succeeded on regular file root')

        try:
            declarations({})
        except ValueError as err:
            assert 'missing required crate root' in str(err), f'unexpected empty-sources error: {err}'
        else:
            raise AssertionError('declarations({}) did not fail with ValueError')

        # Fail-closed checks on unreadable .rs file (0000), unreadable dir (0000), and unsearchable dir (0444),
        # plus read-only non-.rs file tolerance and 0555 recognizer_binary retry.
        if os.name != 'nt':
            probe_ro = base / 'dac_probe'
            write_new_text(probe_ro, 'x')
            os.chmod(probe_ro, 0o444)
            try:
                probe_ro.write_text('y', encoding='utf-8')
                dac_enforced = False
            except PermissionError:
                dac_enforced = True
            os.chmod(probe_ro, 0o644)

            if dac_enforced:
                for label, setup in (
                    ('unreadable .rs file', lambda d: (write_new_text(d / 'secret.rs', 'fn a() {}\n'), os.chmod(d / 'secret.rs', 0o000))),
                    ('unreadable 0000 dir', lambda d: ((d / 'locked').mkdir(), write_new_text(d / 'locked/a.rs', ''), os.chmod(d / 'locked', 0o000))),
                    ('unsearchable 0444 dir', lambda d: ((d / 'noexec').mkdir(), write_new_text(d / 'noexec/a.rs', ''), os.chmod(d / 'noexec', 0o444))),
                ):
                    case_dir = base / f'perm_{label.replace(" ", "_").replace(".", "")}'
                    case_dir.mkdir()
                    try:
                        setup(case_dir)
                        try:
                            scan_src_inventory(case_dir)
                        except PermissionError:
                            pass
                        else:
                            raise AssertionError(f'scan_src_inventory silently skipped {label}')
                    finally:
                        _restore_tree_permissions_best_effort(case_dir)
                        for p in case_dir.rglob('*'):
                            if not p.is_symlink():
                                try:
                                    os.chmod(p, 0o700 if p.is_dir() else 0o600)
                                except OSError:
                                    pass

                # Unreadable non-.rs file in src/ passes scan and copy_tree_for_e2e(allow_unreadable_non_rs=True).
                unreadable_note_src = base / 'unreadable_note_src'
                unreadable_note_src.mkdir()
                write_new_text(unreadable_note_src / 'lib.rs', 'pub fn ok() {}\n')
                note_path = unreadable_note_src / 'README.md'
                write_new_text(note_path, 'secret note\n')
                os.chmod(note_path, 0o000)
                try:
                    s_n, d_n, e_n = scan_src_inventory(unreadable_note_src)
                    assert 'README.md' in e_n and 'lib.rs' in s_n
                    copy_tree_for_e2e(unreadable_note_src, base / 'unreadable_note_dst', allow_unreadable_non_rs=True)
                finally:
                    os.chmod(note_path, 0o644)

                # Read-only 0555 recognizer executable can be snapshotted even if destination already exists read-only.
                ro_bin = base / 'ro_recognizer'
                ro_bin.write_bytes(b'bin')
                os.chmod(ro_bin, 0o555)
                ro_priv = base / 'ro_priv'
                ro_priv.mkdir()
                first = recognizer_binary(ro_bin, ro_priv)
                second = recognizer_binary(ro_bin, ro_priv)
                assert first == second and second.read_bytes() == b'bin'
                os.chmod(ro_bin, 0o755)
                os.chmod(second, 0o755)


def module_audit_self_test(sources, rows, *, dirs=(), extra_files=(), src_root=None):
    base_dirs = frozenset(dirs)
    base_extra_files = frozenset(extra_files)
    occupied = occupied_inventory_paths(
        sources, dirs=base_dirs, extra_files=base_extra_files, extra_reserved=EXCLUDED_SOURCES,
    )

    def pick_name(base, *, prefixes=('',), mod_files=(), reserved=(), suffix=''):
        return choose_unused_ident(
            base, occupied, prefixes=prefixes, sources=sources, mod_files=mod_files,
            reserved=reserved, suffix=suffix, fs_root=src_root,
        )

    def audit(case_sources, *, case_dirs=(), case_extra_files=()):
        return declarations(
            case_sources,
            dirs=base_dirs | frozenset(case_dirs),
            extra_files=base_extra_files | frozenset(case_extra_files),
        )

    # Rust 2018 candidate resolution unit checks: crate roots (`lib.rs`, `main.rs`) and `mod.rs`
    # own their parent directory; other files own `<parent>/<stem>/`; inline `mod` nesting extends
    # that directory.
    assert module_candidates('lib.rs', 'model_tests') == ['model_tests.rs', 'model_tests/mod.rs']
    assert module_candidates('main.rs', 'model_tests') == ['model_tests.rs', 'model_tests/mod.rs']
    assert module_candidates('package.rs', 'authority') == ['package/authority.rs', 'package/authority/mod.rs']
    assert module_candidates('package/mod.rs', 'authority') == ['package/authority.rs', 'package/authority/mod.rs']
    assert module_candidates('sub/lib.rs', 'child') == ['sub/lib/child.rs', 'sub/lib/child/mod.rs']
    assert module_candidates('lib.rs', 'inner', ('outer',)) == ['outer/inner.rs', 'outer/inner/mod.rs']
    assert module_candidates('package.rs', 'leaf', ('outer', 'mid')) == ['package/outer/mid/leaf.rs', 'package/outer/mid/leaf/mod.rs']
    assert module_candidates('package/mod.rs', 'leaf', ('outer',)) == ['package/outer/leaf.rs', 'package/outer/leaf/mod.rs']
    # Rust #[path] candidate resolution unit checks matching rustc's DirOwnership + #[path] rules.
    assert resolve_module_candidates('lib.rs', (('outer', None), ('inner', 'custom.rs'))) == ['outer/custom.rs']
    assert resolve_module_candidates('package.rs', (('outer', None), ('inner', 'custom.rs'))) == ['package/outer/custom.rs']
    assert resolve_module_candidates('package.rs', (('renamed', 'bar.rs'),)) == ['bar.rs']
    assert resolve_module_candidates('package.rs', (('outer', 'custom'), ('inner', None))) == ['custom/inner.rs', 'custom/inner/mod.rs']
    assert resolve_module_candidates('package.rs', (('outer', None), ('mid', 'sub'), ('inner', None))) == [
        'package/outer/sub/inner.rs',
        'package/outer/sub/inner/mod.rs',
    ]
    assert resolve_module_candidates('sub/child.rs', (('outer', None), ('inner', 'bar.rs'))) == ['sub/child/outer/bar.rs']
    assert resolve_module_candidates('sub/child.rs', (('outer', 'custom'), ('inner', None))) == ['sub/custom/inner.rs', 'sub/custom/inner/mod.rs']
    assert resolve_module_candidates('alt.rs', (('outer', None), ('leaf', 'custom.rs')), owns_dir=True) == ['outer/custom.rs']
    assert resolve_module_candidates('alt.rs', (('outer', None), ('leaf', 'custom.rs')), owns_dir=False) == ['alt/outer/custom.rs']
    assert resolve_module_candidates(
        'package.rs',
        (('outer', None), ('inner', '../shared.rs')),
        owns_dir=False,
        path_tree=PathTree(files=('package.rs', 'package/shared.rs'), dirs=('package/outer',)),
    ) == ['package/shared.rs']
    for bad_tree in (None, PathTree(files=('package.rs', 'package/shared.rs'))):
        try:
            resolve_module_candidates('package.rs', (('outer', None), ('inner', '../shared.rs')), owns_dir=False, path_tree=bad_tree)
        except ValueError:
            pass
        else:
            raise AssertionError('resolve_module_candidates silently folded .. without a verified directory')
    try:
        resolve_module_candidates(
            'lib.rs',
            (('outer', None), ('leaf', 'other.rs/../shared.rs')),
            owns_dir=True,
            path_tree=PathTree(files=('lib.rs', 'outer/other.rs', 'outer/shared.rs')),
        )
    except ValueError as error:
        assert "non-directory 'outer/other.rs'" in str(error), f'unexpected regular-file error: {error}'
    else:
        raise AssertionError('resolve_module_candidates silently folded .. across a regular file')

    # Astra Finding 1 mutation: removing `#[cfg(test)]` from root `mod model_tests;`, adding an
    # unregistered Vec consumer to `src/model_tests.rs`, and supplying a clean decoy
    # `src/lib/model_tests.rs` must be REJECTED (rustc loads `src/model_tests.rs`, not `lib/model_tests.rs`).
    astra_decoy = dict(sources)
    replaced_model = astra_decoy['lib.rs'].replace(
        '#[cfg(test)]\n#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]\nmod model_tests;',
        '#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]\nmod model_tests;',
        1,
    )
    assert replaced_model != astra_decoy['lib.rs'], 'expected #[cfg(test)] mod model_tests in lib.rs'
    astra_decoy['lib.rs'] = replaced_model
    astra_decoy['model_tests.rs'] += '\nfn unregistered_vec_leak() -> Vec<u8> { Vec::new() }\n'
    astra_decoy['lib/model_tests.rs'] = 'pub fn clean_decoy() {}\n'
    try:
        audit(astra_decoy)
    except ValueError as error:
        assert 'lib.rs: external module model_tests resolves to excluded test source model_tests.rs' in str(error), (
            f'unexpected diagnostic for Astra decoy mutation: {error}'
        )
    else:
        raise AssertionError('audit accepted unconditional root mod model_tests via unrelated lib/model_tests.rs decoy')

    # Clean control for Astra Finding 1: keeping `#[cfg(test)]` on `mod model_tests;` accepts
    # `src/model_tests.rs` as the resolved test-excluded file (even with an unrelated clean file).
    clean_control = dict(sources)
    assert audit(clean_control) == rows, 'pristine crate with #[cfg(test)] mod model_tests must pass audit'

    # Ambiguity between `foo.rs` and `foo/mod.rs` must be rejected (matches rustc E0761).
    ambig_mod = pick_name('ambig_probe', prefixes=('',), mod_files=('lib.rs',))
    ambiguous = dict(sources)
    ambiguous['lib.rs'] += f'\nmod {ambig_mod};\n'
    ambiguous[f'{ambig_mod}.rs'] = 'pub fn a() {}\n'
    ambiguous[f'{ambig_mod}/mod.rs'] = 'pub fn b() {}\n'
    try:
        audit(ambiguous)
    except ValueError as error:
        assert f'lib.rs: external module {ambig_mod} is ambiguous' in str(error), f'unexpected diagnostic for ambiguous module: {error}'
    else:
        raise AssertionError('audit accepted ambiguous external module with both .rs and /mod.rs')

    # Non-root file (`package.rs`) must NOT resolve `mod sibling_decoy;` to sibling `sibling_decoy.rs`.
    sibling_mod = pick_name('sibling_decoy', prefixes=('', 'package'), mod_files=('package.rs',))
    sibling_decoy = dict(sources)
    sibling_decoy['package.rs'] += f'\nmod {sibling_mod};\n'
    sibling_decoy[f'{sibling_mod}.rs'] = 'pub fn wrong_dir() {}\n'
    try:
        audit(sibling_decoy)
    except ValueError as error:
        assert f'package.rs: external module {sibling_mod} has no supplied audited source' in str(error), (
            f'unexpected diagnostic for sibling decoy: {error}'
        )
    else:
        raise AssertionError('audit allowed package.rs external module to resolve to sibling root file')

    # `mod.rs` file owns its parent directory (`dir_mod/mod.rs` -> `dir_mod/child.rs`, never `dir_mod/mod/child.rs`).
    dir_mod = pick_name('dir_mod', prefixes=('',), mod_files=('lib.rs',))
    mod_rs_wrong = dict(sources)
    mod_rs_wrong['lib.rs'] += f'\nmod {dir_mod};\n'
    mod_rs_wrong[f'{dir_mod}/mod.rs'] = 'mod child;\n'
    mod_rs_wrong[f'{dir_mod}/mod/child.rs'] = 'pub fn wrong() {}\n'
    try:
        audit(mod_rs_wrong)
    except ValueError as error:
        assert f'{dir_mod}/mod.rs: external module child has no supplied audited source' in str(error), (
            f'unexpected diagnostic for mod.rs wrong-dir decoy: {error}'
        )
    else:
        raise AssertionError(f'audit allowed {dir_mod}/mod.rs external module to resolve to {dir_mod}/mod/child.rs')

    mod_rs_clean = dict(sources)
    mod_rs_clean['lib.rs'] += f'\nmod {dir_mod};\n'
    mod_rs_clean[f'{dir_mod}/mod.rs'] = 'mod child;\n'
    mod_rs_clean[f'{dir_mod}/child.rs'] = 'pub fn ok() {}\n'
    assert audit(mod_rs_clean) == rows, 'clean mod.rs -> sibling child.rs should pass audit'

    # Nested inline-module declaration case: `#[cfg(test)] mod outer { mod inner; }` resolves
    # relative to `<dir(F)>/outer/`, rejecting wrong-directory decoys and accepting the rustc path.
    lib_inline_outer = pick_name('outer_probe', prefixes=('', 'lib'), mod_files=('lib.rs',))
    lib_inline_inner = pick_name('inner_probe', prefixes=('',), reserved={lib_inline_outer})
    nested_inline_wrong = dict(sources)
    nested_inline_wrong['lib.rs'] += f'\n#[cfg(test)]\nmod {lib_inline_outer} {{\n    mod {lib_inline_inner};\n}}\n'
    nested_inline_wrong[f'{lib_inline_inner}.rs'] = 'pub fn wrong_root() {}\n'
    nested_inline_wrong[f'lib/{lib_inline_outer}/{lib_inline_inner}.rs'] = 'pub fn wrong_lib_dir() {}\n'
    try:
        audit(nested_inline_wrong)
    except ValueError as error:
        assert f'lib.rs: external module {lib_inline_outer}::{lib_inline_inner} has no supplied audited source' in str(error), (
            f'unexpected diagnostic for nested inline wrong-dir decoy: {error}'
        )
    else:
        raise AssertionError('audit accepted nested inline module declaration via wrong directory')

    nested_inline_clean = dict(sources)
    nested_inline_clean['lib.rs'] += f'\n#[cfg(test)]\nmod {lib_inline_outer} {{\n    mod {lib_inline_inner};\n}}\n'
    nested_inline_clean[f'{lib_inline_outer}/{lib_inline_inner}.rs'] = 'pub fn ok() {}\n'
    assert audit(nested_inline_clean) == rows, 'clean nested inline module declaration in lib.rs should pass audit'

    pkg_inline_outer = pick_name('outer_probe', prefixes=('', 'package'), mod_files=('package.rs',))
    pkg_inline_inner = pick_name('inner_probe', prefixes=('package',), reserved={pkg_inline_outer})
    nested_inline_pkg_wrong = dict(sources)
    nested_inline_pkg_wrong['package.rs'] += f'\n#[cfg(test)]\nmod {pkg_inline_outer} {{\n    mod {pkg_inline_inner};\n}}\n'
    nested_inline_pkg_wrong[f'{pkg_inline_outer}/{pkg_inline_inner}.rs'] = 'pub fn missing_package_dir() {}\n'
    nested_inline_pkg_wrong[f'package/{pkg_inline_inner}.rs'] = 'pub fn missing_outer_dir() {}\n'
    try:
        audit(nested_inline_pkg_wrong)
    except ValueError as error:
        assert f'package.rs: external module {pkg_inline_outer}::{pkg_inline_inner} has no supplied audited source' in str(error), (
            f'unexpected diagnostic for nested inline package wrong-dir decoy: {error}'
        )
    else:
        raise AssertionError('audit accepted nested inline module declaration in package.rs via wrong directory')

    nested_inline_pkg_clean = dict(sources)
    nested_inline_pkg_clean['package.rs'] += f'\n#[cfg(test)]\nmod {pkg_inline_outer} {{\n    mod {pkg_inline_inner};\n}}\n'
    nested_inline_pkg_clean[f'package/{pkg_inline_outer}/{pkg_inline_inner}.rs'] = 'pub fn ok() {}\n'
    assert audit(nested_inline_pkg_clean) == rows, 'clean nested inline module declaration in package.rs should pass audit'

    # Low A regression: nested #[cfg(test)] external modules with #[path = "..."] must resolve
    # using rustc rules (declaring file directory composed with inline-module path stack), never
    # reading a wrong-directory decoy or rejecting a valid #[path] layout.
    lib_path_outer = pick_name('outer_probe', prefixes=('',), mod_files=('lib.rs',))
    nested_path_clean = dict(sources)
    nested_path_clean['lib.rs'] += f'\n#[cfg(test)]\nmod {lib_path_outer} {{\n    #[path = "custom_leaf.rs"]\n    mod inner_probe;\n}}\n'
    nested_path_clean[f'{lib_path_outer}/custom_leaf.rs'] = 'pub fn ok() {}\n'
    assert audit(nested_path_clean) == rows, (
        f'nested #[cfg(test)] external module with #[path] in lib.rs should resolve to {lib_path_outer}/custom_leaf.rs'
    )

    nested_path_decoy = dict(sources)
    nested_path_decoy['lib.rs'] += f'\n#[cfg(test)]\nmod {lib_path_outer} {{\n    #[path = "custom_leaf.rs"]\n    mod inner_probe;\n}}\n'
    nested_path_decoy[f'{lib_path_outer}/inner_probe.rs'] = 'pub fn wrong_unpathed_decoy() {}\n'
    try:
        audit(nested_path_decoy)
    except ValueError as error:
        assert f'{lib_path_outer}/custom_leaf.rs' in str(error) and f'{lib_path_outer}::inner_probe' in str(error), (
            f'unexpected diagnostic for missing #[path] target with decoy: {error}'
        )
    else:
        raise AssertionError(f'audit accepted nested #[path] module via unpathed decoy {lib_path_outer}/inner_probe.rs')

    # Non-root declaring file (package.rs): inline mod without #[path] owns package/<outer>/,
    # so leaf #[path = "custom_leaf.rs"] resolves to package/<outer>/custom_leaf.rs.
    pkg_path_outer = pick_name('outer_probe', prefixes=('', 'package'), mod_files=('package.rs',))
    nested_path_pkg_clean = dict(sources)
    nested_path_pkg_clean['package.rs'] += f'\n#[cfg(test)]\nmod {pkg_path_outer} {{\n    #[path = "custom_leaf.rs"]\n    mod inner_probe;\n}}\n'
    nested_path_pkg_clean[f'package/{pkg_path_outer}/custom_leaf.rs'] = 'pub fn ok() {}\n'
    assert audit(nested_path_pkg_clean) == rows, (
        f'nested #[path] module in package.rs should resolve to package/{pkg_path_outer}/custom_leaf.rs'
    )

    nested_path_pkg_wrong = dict(sources)
    nested_path_pkg_wrong['package.rs'] += f'\n#[cfg(test)]\nmod {pkg_path_outer} {{\n    #[path = "custom_leaf.rs"]\n    mod inner_probe;\n}}\n'
    nested_path_pkg_wrong[f'{pkg_path_outer}/custom_leaf.rs'] = 'pub fn missing_package_dir() {}\n'
    nested_path_pkg_wrong[f'package/{pkg_path_outer}/inner_probe.rs'] = 'pub fn wrong_unpathed_decoy() {}\n'
    try:
        audit(nested_path_pkg_wrong)
    except ValueError as error:
        assert f'package/{pkg_path_outer}/custom_leaf.rs' in str(error), f'unexpected diagnostic for package.rs nested #[path] wrong dir: {error}'
    else:
        raise AssertionError('audit accepted package.rs nested #[path] module from wrong directory')

    # Non-root declaring file (package.rs): #[path] on top-level inline mod or top-level external
    # #[cfg(test)] mod resolves relative to package.rs's parent directory (not package/).
    pkg_custom_dir = pick_name('custom_dir', prefixes=('', 'package'))
    pkg_custom_outer = pick_name('outer_probe', prefixes=('package',), mod_files=('package.rs',), reserved={pkg_custom_dir})
    inline_path_pkg_clean = dict(sources)
    inline_path_pkg_clean['package.rs'] += (
        f'\n#[cfg(test)]\n#[path = "{pkg_custom_dir}"]\nmod {pkg_custom_outer} {{\n    mod inner_probe;\n}}\n'
    )
    inline_path_pkg_clean[f'{pkg_custom_dir}/inner_probe.rs'] = 'pub fn ok() {}\n'
    assert audit(inline_path_pkg_clean) == rows, 'inline #[path] in package.rs should resolve relative to declaring file directory'

    inline_path_pkg_wrong = dict(sources)
    inline_path_pkg_wrong['package.rs'] += (
        f'\n#[cfg(test)]\n#[path = "{pkg_custom_dir}"]\nmod {pkg_custom_outer} {{\n    mod inner_probe;\n}}\n'
    )
    inline_path_pkg_wrong[f'package/{pkg_custom_dir}/inner_probe.rs'] = 'pub fn wrong_subdir() {}\n'
    try:
        audit(inline_path_pkg_wrong)
    except ValueError as error:
        assert f'{pkg_custom_outer}::inner_probe' in str(error), f'unexpected diagnostic for inline #[path] wrong dir: {error}'
    else:
        raise AssertionError('audit resolved package.rs top-level inline #[path] under package/ instead of declaring dir')

    pkg_top_alt = pick_name('top_alt', prefixes=('',))
    pkg_top_renamed = pick_name('renamed_probe', prefixes=('package',), mod_files=('package.rs',), reserved={pkg_top_alt})
    top_path_pkg_clean = dict(sources)
    top_path_pkg_clean['package.rs'] += f'\n#[cfg(test)]\n#[path = "{pkg_top_alt}.rs"]\nmod {pkg_top_renamed};\n'
    top_path_pkg_clean[f'{pkg_top_alt}.rs'] = 'pub fn ok() {}\n'
    assert audit(top_path_pkg_clean) == rows, 'top-level #[cfg(test)] #[path] in package.rs should resolve relative to declaring dir'

    # Low 2: Relative `..` may only fold across an existing directory (never missing or regular file).
    pkg_rel_outer = pick_name('outer_probe', prefixes=('package',), mod_files=('package.rs',))
    pkg_rel_shared = pick_name('shared_leaf', prefixes=('package',), reserved={pkg_rel_outer})
    pkg_rel_dir = f'package/{pkg_rel_outer}'
    assert pkg_rel_dir not in occupied
    assert src_root is None or not os.path.lexists(Path(src_root) / pkg_rel_dir)
    rel_parent_missing_dir = dict(sources)
    rel_parent_missing_dir['package.rs'] += (
        f'\n#[cfg(test)]\nmod {pkg_rel_outer} {{\n    #[path = "../{pkg_rel_shared}.rs"]\n    mod inner_probe;\n}}\n'
    )
    rel_parent_missing_dir[f'package/{pkg_rel_shared}.rs'] = 'pub fn ok() {}\n'
    try:
        audit(rel_parent_missing_dir)
    except ValueError as error:
        assert f"missing directory '{pkg_rel_dir}'" in str(error), (
            f'unexpected diagnostic for missing {pkg_rel_dir} dir: {error}'
        )
    else:
        raise AssertionError(
            f'audit accepted ../{pkg_rel_shared}.rs without existing {pkg_rel_dir} directory'
        )

    assert audit(rel_parent_missing_dir, case_dirs=(pkg_rel_dir,)) == rows, (
        f'nested #[path = "../{pkg_rel_shared}.rs"] inside package.rs should resolve when {pkg_rel_dir}/ exists'
    )

    # Low 2 named cases in lib.rs: missing directory, regular file, and real directory (empty + non-empty).
    l2_outer = pick_name('outer_l2', prefixes=('',), mod_files=('lib.rs',))
    l2_shared = pick_name('shared_l2', prefixes=('',), reserved={l2_outer})
    assert l2_outer not in occupied
    assert src_root is None or not os.path.lexists(Path(src_root) / l2_outer)
    l2_missing = dict(sources)
    l2_missing['lib.rs'] += f'\n#[cfg(test)]\nmod {l2_outer} {{\n    #[path = "../{l2_shared}.rs"]\n    mod leaf;\n}}\n'
    l2_missing[f'{l2_shared}.rs'] = 'pub fn ok() {}\n'
    try:
        audit(l2_missing)
    except ValueError as error:
        assert f"missing directory '{l2_outer}'" in str(error), f'unexpected Low 2 missing-dir diagnostic: {error}'
    else:
        raise AssertionError(f'audit accepted {l2_outer}/../{l2_shared}.rs without {l2_outer}/ directory')

    assert audit(l2_missing, case_dirs=(l2_outer,)) == rows, (
        f'{l2_outer}/../{l2_shared}.rs should pass when empty {l2_outer}/ directory exists'
    )
    assert audit(l2_missing, case_dirs=(l2_outer,), case_extra_files=(f'{l2_outer}/README.md',)) == rows, (
        f'{l2_outer}/../{l2_shared}.rs should pass when {l2_outer}/ contains only README.md'
    )
    assert audit(l2_missing, case_extra_files=(f'{l2_outer}/README.md',)) == rows, (
        f'{l2_outer}/../{l2_shared}.rs should pass when {l2_outer}/ is carried via extra_files'
    )
    l2_non_empty = dict(l2_missing)
    l2_non_empty[f'{l2_outer}/keep.rs'] = 'pub fn ok() {}\n'
    assert audit(l2_non_empty) == rows, (
        f'{l2_outer}/../{l2_shared}.rs should pass when non-empty {l2_outer}/ directory exists'
    )

    l2_reg_file = dict(sources)
    l2_reg_file['lib.rs'] += f'\n#[cfg(test)]\nmod {l2_outer} {{\n    #[path = "other.rs/../{l2_shared}.rs"]\n    mod leaf;\n}}\n'
    l2_reg_file[f'{l2_outer}/other.rs'] = 'pub fn other() {}\n'
    l2_reg_file[f'{l2_outer}/{l2_shared}.rs'] = 'pub fn shared() {}\n'
    try:
        audit(l2_reg_file)
    except ValueError as error:
        assert f"non-directory '{l2_outer}/other.rs'" in str(error), f'unexpected Low 2 regular-file diagnostic: {error}'
    else:
        raise AssertionError(f'audit accepted other.rs/../{l2_shared}.rs traversing regular file other.rs')

    l2_extra_reg_file = dict(sources)
    l2_extra_reg_file['lib.rs'] += f'\n#[cfg(test)]\nmod {l2_outer} {{\n    #[path = "README.md/../{l2_shared}.rs"]\n    mod leaf;\n}}\n'
    l2_extra_reg_file[f'{l2_outer}/{l2_shared}.rs'] = 'pub fn shared() {}\n'
    try:
        audit(l2_extra_reg_file, case_dirs=(l2_outer,), case_extra_files=(f'{l2_outer}/README.md',))
    except ValueError as error:
        assert f"non-directory '{l2_outer}/README.md'" in str(error), (
            f'unexpected Low 2 extra-file regular-file diagnostic: {error}'
        )
    else:
        raise AssertionError(f'audit accepted README.md/../{l2_shared}.rs traversing non-Rust file README.md')

    # Verify reject_mutation and check_controls/accept_control preserve both dirs and extra_files
    # when the crate traverses a non-Rust directory (empty or README-only).
    sample_mutation = mutation_cases()['undeclared consumer']
    for label_suffix, case_dirs, case_extra_files in (
        ('empty dir', (l2_outer,), ()),
        ('README-only dir', (l2_outer,), (f'{l2_outer}/README.md',)),
    ):
        merged_dirs = base_dirs | frozenset(case_dirs)
        merged_extra_files = base_extra_files | frozenset(case_extra_files)
        rejected = reject_mutation(
            l2_missing, 'undeclared consumer', sample_mutation,
            dirs=merged_dirs, extra_files=merged_extra_files, src_root=src_root,
        )
        assert rejected['label'] == 'undeclared consumer', f'reject_mutation failed with {label_suffix}'
        control_sources = dict(l2_missing)
        control_sources['lib.rs'] += '\nfn l2_inventory_control() { consume(|a| { a }); }\n'
        check_controls(
            {f'l2 inventory control ({label_suffix})': (control_sources, False)}, rows,
            dirs=merged_dirs, extra_files=merged_extra_files,
        )

    # Low 1 named cases: a file loaded via #[path] owns its parent directory (no extra stem).
    l1_alt = pick_name('alt_l1', prefixes=('',))
    l1_renamed = pick_name('renamed_l1', prefixes=('',), mod_files=('lib.rs',), reserved={l1_alt})
    l1_outer = pick_name('outer_l1', prefixes=('',), reserved={l1_alt, l1_renamed})
    l1_ord = pick_name('renamed_ord', prefixes=('',), mod_files=('lib.rs',), reserved={l1_alt, l1_renamed, l1_outer})
    l1_alt_body = f'#[cfg(test)]\nmod {l1_outer} {{\n    #[path = "custom_l1.rs"]\n    mod leaf;\n}}\n'

    l1_row1 = dict(sources)
    l1_row1['lib.rs'] += f'\n#[cfg(test)]\n#[path = "{l1_alt}.rs"]\nmod {l1_renamed};\n'
    l1_row1[f'{l1_alt}.rs'] = l1_alt_body
    l1_row1[f'{l1_outer}/custom_l1.rs'] = 'pub fn ok() {}\n'
    assert audit(l1_row1) == rows, (
        f'#[path]-loaded {l1_alt}.rs should resolve {l1_outer}/custom_l1.rs without an {l1_alt}/ stem'
    )

    l1_row2 = dict(sources)
    l1_row2['lib.rs'] += f'\n#[cfg(test)]\n#[path = "{l1_alt}.rs"]\nmod {l1_renamed};\n'
    l1_row2[f'{l1_alt}.rs'] = l1_alt_body
    l1_row2[f'{l1_alt}/{l1_outer}/custom_l1.rs'] = 'pub fn wrong_stem_dir() {}\n'
    try:
        audit(l1_row2)
    except ValueError as error:
        assert f'{l1_outer}/custom_l1.rs' in str(error), f'unexpected Low 1 row2 diagnostic: {error}'
    else:
        raise AssertionError(f'audit accepted {l1_alt}/{l1_outer}/custom_l1.rs for a #[path]-loaded file')

    # Ordinary file module control: keeps stem (<l1_ord>/<l1_outer>/custom_l1.rs passes; <l1_outer>/custom_l1.rs fails).
    l1_ord_ok = dict(sources)
    l1_ord_ok['lib.rs'] += f'\n#[cfg(test)]\nmod {l1_ord};\n'
    l1_ord_ok[f'{l1_ord}.rs'] = l1_alt_body
    l1_ord_ok[f'{l1_ord}/{l1_outer}/custom_l1.rs'] = 'pub fn ok() {}\n'
    assert audit(l1_ord_ok) == rows, 'ordinary file module should retain its stem directory'

    l1_ord_bad = dict(sources)
    l1_ord_bad['lib.rs'] += f'\n#[cfg(test)]\nmod {l1_ord};\n'
    l1_ord_bad[f'{l1_ord}.rs'] = l1_alt_body
    l1_ord_bad[f'{l1_outer}/custom_l1.rs'] = 'pub fn missing_stem() {}\n'
    try:
        audit(l1_ord_bad)
    except ValueError as error:
        assert f'{l1_ord}/{l1_outer}/custom_l1.rs' in str(error), f'unexpected ordinary stem diagnostic: {error}'
    else:
        raise AssertionError('audit skipped stem directory for ordinary file module')

    # Low 3 named case: path-free test module under #[cfg_attr(true, doc = "hello")] passes;
    # conditional #[path] under #[cfg_attr(true, path = ...)] is rejected.
    l3_outer = pick_name('outer_l3', prefixes=('',), mod_files=('lib.rs',))
    l3_ok = dict(sources)
    l3_ok['lib.rs'] += f'\n#[cfg(test)]\nmod {l3_outer} {{\n    #[cfg_attr(true, doc = "hello")]\n    mod leaf_l3;\n}}\n'
    l3_ok[f'{l3_outer}/leaf_l3.rs'] = 'pub fn ok() {}\n'
    assert audit(l3_ok) == rows, 'path-free test module under #[cfg_attr(true, doc = "hello")] should pass'

    l3_cond_path = dict(sources)
    l3_cond_path['lib.rs'] += f'\n#[cfg(test)]\nmod {l3_outer} {{\n    #[cfg_attr(true, path = "leaf_l3.rs")]\n    mod leaf_l3;\n}}\n'
    l3_cond_path[f'{l3_outer}/leaf_l3.rs'] = 'pub fn ok() {}\n'
    try:
        audit(l3_cond_path)
    except ValueError as error:
        assert 'conditional path attribute is unsupported' in str(error), f'unexpected Low 3 conditional-path diagnostic: {error}'
    else:
        raise AssertionError('audit accepted conditional #[path] under #[cfg_attr(true, path = ...)]')

    escape_outer = pick_name('outer_probe', prefixes=('',), mod_files=('lib.rs',))
    escape_path = dict(sources)
    escape_path['lib.rs'] += f'\n#[cfg(test)]\nmod {escape_outer} {{\n    #[path = "../../outside.rs"]\n    mod inner_probe;\n}}\n'
    try:
        audit(escape_path)
    except ValueError as error:
        assert 'escapes crate source root' in str(error), f'unexpected diagnostic for escaping #[path]: {error}'
    else:
        raise AssertionError('audit accepted escaping #[path] leaving src/')

    # Leaf #[path = "bar"] matches only the exact file, never bar/mod.rs or bar.rs.
    exact_outer = pick_name('outer_probe', prefixes=('',), mod_files=('lib.rs',))
    exact_file_only = dict(sources)
    exact_file_only['lib.rs'] += f'\n#[cfg(test)]\nmod {exact_outer} {{\n    #[path = "bar"]\n    mod inner_probe;\n}}\n'
    exact_file_only[f'{exact_outer}/bar/mod.rs'] = 'pub fn dir_not_file() {}\n'
    exact_file_only[f'{exact_outer}/bar.rs'] = 'pub fn ext_not_added() {}\n'
    try:
        audit(exact_file_only)
    except ValueError as error:
        assert f'{exact_outer}/bar' in str(error), f'unexpected diagnostic for exact-file #[path]: {error}'
    else:
        raise AssertionError('audit resolved #[path = "bar"] as bar.rs or bar/mod.rs instead of exact path')

    # Production #[path] remains forbidden.
    prod_path_mod = pick_name('prod_path_probe', prefixes=('',), mod_files=('lib.rs',))
    prod_path = dict(sources)
    prod_path['lib.rs'] += f'\n#[path = "model_tests.rs"]\nmod {prod_path_mod};\n'
    try:
        audit(prod_path)
    except ValueError as error:
        assert 'unrecognized attribute' in str(error), f'unexpected diagnostic for production #[path]: {error}'
    else:
        raise AssertionError('audit accepted #[path] on a production module declaration')

    # Unconditional production modules ending in `_tests.rs` must still be audited, never skipped by suffix.
    nested_tests_mod = pick_name('fixture', prefixes=('package',), mod_files=('package.rs',), suffix='_tests')
    nested_leak = dict(sources)
    nested_leak['package.rs'] += f'\nmod {nested_tests_mod};\n'
    nested_leak[f'package/{nested_tests_mod}.rs'] = 'fn leak(pkg: &crate::package::Package) -> usize { pkg.entries.len() }\n'
    try:
        audit(nested_leak)
    except ValueError as error:
        assert f'package/{nested_tests_mod}.rs::leak' in str(error), f'unexpected diagnostic for nested _tests.rs leak: {error}'
    else:
        raise AssertionError('audit skipped unconditional nested _tests.rs production module with undeclared consumption')

    # Clean non-consuming unconditional nested `_tests.rs` module is audited and accepted.
    nested_clean = dict(sources)
    nested_clean['package.rs'] += f'\nmod {nested_tests_mod};\n'
    nested_clean[f'package/{nested_tests_mod}.rs'] = 'pub(crate) fn helper() -> usize { 1 }\n'
    assert audit(nested_clean) == rows, 'clean unconditional nested _tests.rs module should pass audit'

    # Removing `#[cfg(test)]` from an allowlisted test module must fail closed.
    unconditional_test_mod = dict(sources)
    replaced = unconditional_test_mod['lib.rs'].replace('#[cfg(test)]\nmod contract_tests;', 'mod contract_tests;', 1)
    assert replaced != unconditional_test_mod['lib.rs'], 'expected #[cfg(test)] mod contract_tests in lib.rs'
    unconditional_test_mod['lib.rs'] = replaced
    try:
        audit(unconditional_test_mod)
    except ValueError as error:
        assert 'lib.rs: external module contract_tests' in str(error), f'unexpected diagnostic for unconditional contract_tests: {error}'
    else:
        raise AssertionError('audit accepted allowlisted test module declared unconditionally without #[cfg(test)]')

    return {'pkg_rel_outer': pkg_rel_dir, 'l2_outer': l2_outer}


_E2E_SELF_TEST_GUARD = '_WORDCRAFT_OBSERVATION_E2E_SELF_TEST'


def readme_dir_e2e_self_test(root, rows, jobs, timings):
    # End-to-end --check --self-test control: exercises real on-disk README-only directories,
    # colliding control names, empty directories, live relative external file symlinks (Low 2),
    # and read-only source files/directories (Low 4) across plain --check and full --self-test
    # (including shard workers at --jobs 1 and --jobs 4).
    with tempfile.TemporaryDirectory(prefix='wordcraft-validate-e2e-') as directory:
        base = Path(directory)
        staged_crate = base / 'staged'
        tmp_crate = base / 'validate'
        try:
            copy_tree_for_e2e(root / 'src', staged_crate / 'src', allow_unreadable_non_rs=True)
            copy_tree_for_e2e(
                root / 'observations',
                staged_crate / 'observations',
                ignore_names=('target', '__pycache__'),
            )
            (staged_crate / 'observation-contracts.md').write_bytes((root / 'observation-contracts.md').read_bytes())

            # Permanent Low 2 + Low 4 e2e regression staged before copying into `tmp_crate`:
            # - live relative file symlink `src/<external_tests>.rs -> ../fixtures/<external_tests>.rs`
            #   referenced by `#[cfg(test)] mod <external_tests>;` in `src/lib.rs` (Low 2);
            # - mode-0444 `src/lib.rs` and mode-0555 `src/package/` (Low 4 + read-only dir).
            staged_src = staged_crate / 'src'
            staged_sources, staged_dirs, staged_extra = scan_src_inventory(staged_src)
            staged_occupied = occupied_inventory_paths(
                staged_sources, dirs=staged_dirs, extra_files=staged_extra, extra_reserved=EXCLUDED_SOURCES,
            )
            if hasattr(os, 'symlink'):
                ext_mod = choose_unused_ident(
                    'external_tests',
                    staged_occupied,
                    prefixes=('',),
                    sources=staged_sources,
                    mod_files=('lib.rs',),
                    fs_root=staged_src,
                )
                staged_fixtures = staged_crate / '_e2e_ext_fixtures'
                staged_fixtures.mkdir()
                ext_target = staged_fixtures / f'{ext_mod}.rs'
                write_new_text(ext_target, '// live relative external test fixture\n')
                try:
                    os.symlink(Path(f'../_e2e_ext_fixtures/{ext_mod}.rs'), staged_src / f'{ext_mod}.rs')
                    staged_lib = staged_src / 'lib.rs'
                    staged_lib.write_text(
                        staged_lib.read_text(encoding='utf-8') + f'\n#[cfg(test)]\nmod {ext_mod};\n',
                        encoding='utf-8',
                    )
                except OSError:
                    pass
            if os.name != 'nt':
                os.chmod(staged_src / 'lib.rs', 0o444)
                if (staged_src / 'package').is_dir() and not (staged_src / 'package').is_symlink():
                    os.chmod(staged_src / 'package', 0o555)

            copy_tree_for_e2e(staged_crate / 'src', tmp_crate / 'src', allow_unreadable_non_rs=True)
            copy_tree_for_e2e(
                staged_crate / 'observations',
                tmp_crate / 'observations',
                ignore_names=('target', '__pycache__'),
            )
            (tmp_crate / 'observation-contracts.md').write_bytes(
                (staged_crate / 'observation-contracts.md').read_bytes()
            )
            if os.name != 'nt':
                assert stat.S_IMODE(os.lstat(staged_src / 'lib.rs').st_mode) == 0o444

            src_dir = tmp_crate / 'src'
            env = dict(os.environ)
            env[_E2E_SELF_TEST_GUARD] = '1'
            env['CARGO_TARGET_DIR'] = str(recognizer_target_dir())
            expected_mutations = f'{len(MUTATION_INVENTORY)} source mutations rejected'
            expected_consumers = f'{len(rows)} declared bounded consumers; register and access audit passed'

            # Permanent collision regression: keep real empty README.md files at the two
            # default missing-directory control paths (`outer_l2/` and `package/outer_probe/`)
            # whenever no entry (including a case alias or symlink) already occupies them.
            for rel_readme in ('outer_l2/README.md', 'package/outer_probe/README.md'):
                readme_path = src_dir / rel_readme
                if (
                    not os.path.lexists(readme_path.parent)
                    and not readme_path.parent.parent.is_symlink()
                    and readme_path.parent.parent.is_dir()
                ):
                    readme_path.parent.mkdir()
                    write_new_text(readme_path, '')

            # Also seed an unrelated directory named `*.rs` and (where symlinks are supported)
            # dangling/directory/cyclic symlinks to verify end-to-end --check and --self-test survival.
            pre_sources, pre_dirs, pre_extra = scan_src_inventory(src_dir)
            pre_occupied = occupied_inventory_paths(
                pre_sources, dirs=pre_dirs, extra_files=pre_extra, extra_reserved=EXCLUDED_SOURCES,
            )
            dir_rs_stem = choose_unused_ident('dir_rs_e2e', pre_occupied, prefixes=('',), fs_root=src_dir)
            dir_rs_path = src_dir / f'{dir_rs_stem}.rs'
            dir_rs_path.mkdir()
            write_new_text(dir_rs_path / 'README.md', 'Directory ending in .rs.\n')
            if hasattr(os, 'symlink'):
                e2e_reserved = {dir_rs_stem}
                missing_target = choose_unused_ident(
                    'missing_e2e_target', pre_occupied, prefixes=('',), reserved=e2e_reserved, fs_root=src_dir,
                )
                e2e_reserved.add(missing_target)
                dir_link_target = (
                    Path('package')
                    if (src_dir / 'package').is_dir() and not (src_dir / 'package').is_symlink()
                    else Path(f'{dir_rs_stem}.rs')
                )
                for base_name, suffix, target in (
                    ('broken_link_e2e', '', Path(missing_target)),
                    ('dangling_e2e', '.rs', Path(f'{missing_target}.rs')),
                    ('loop_dir_e2e', '', Path('.')),
                    ('dir_link_e2e', '', dir_link_target),
                ):
                    stem = choose_unused_ident(base_name, pre_occupied, prefixes=('',), reserved=e2e_reserved, fs_root=src_dir)
                    e2e_reserved.add(stem)
                    try:
                        os.symlink(target, src_dir / f'{stem}{suffix}')
                    except OSError:
                        break

            plain_check = subprocess.run(
                [sys.executable, str(tmp_crate / 'observations/generate.py'), '--check'],
                env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding='utf-8',
            )
            if plain_check.returncode != 0 or expected_consumers not in plain_check.stdout:
                raise ValueError(
                    f'end-to-end --check with colliding README directories failed (exit {plain_check.returncode}):\n'
                    f'{plain_check.stderr}\n{plain_check.stdout}'
                )

            lib_path = src_dir / 'lib.rs'
            lib_text = lib_path.read_text(encoding='utf-8')
            e2e_sources, e2e_dirs, e2e_extra = scan_src_inventory(src_dir)
            e2e_occupied = occupied_inventory_paths(
                e2e_sources,
                dirs=e2e_dirs,
                extra_files=e2e_extra,
                extra_reserved=EXCLUDED_SOURCES,
            )

            outer_name = choose_unused_ident(
                'outer', e2e_occupied, prefixes=('',), sources=e2e_sources, mod_files=('lib.rs',), fs_root=src_dir,
            )
            outer_dir = src_dir / outer_name
            outer_dir.mkdir()
            write_new_text(
                outer_dir / 'README.md',
                'Directory marker with no Rust files so outer/ survives checkout.\n',
            )
            assert [p.name for p in outer_dir.iterdir()] == ['README.md'], f'{outer_name}/ must contain only README.md'

            shared_stem = choose_unused_ident(
                'shared', e2e_occupied, prefixes=('',), reserved={outer_name}, fs_root=src_dir,
            )
            shared_name = f'{shared_stem}.rs'
            write_new_text(src_dir / shared_name, '')

            empty_name = choose_unused_ident(
                'outer_empty_e2e', e2e_occupied, prefixes=('',), sources=e2e_sources, mod_files=('lib.rs',),
                reserved={outer_name, shared_stem}, fs_root=src_dir,
            )
            (src_dir / empty_name).mkdir()

            empty_shared_stem = choose_unused_ident(
                'shared_empty_e2e', e2e_occupied, prefixes=('',),
                reserved={outer_name, shared_stem, empty_name}, fs_root=src_dir,
            )
            empty_shared = f'{empty_shared_stem}.rs'
            write_new_text(src_dir / empty_shared, '')

            if lib_path.is_symlink():
                lib_path.unlink()
            lib_path.write_text(
                lib_text
                + f'\n#[cfg(test)]\nmod {outer_name} {{\n    #[path = "../{shared_name}"]\n    mod leaf;\n}}\n'
                + f'\n#[cfg(test)]\nmod {empty_name} {{\n    #[path = "../{empty_shared}"]\n    mod leaf;\n}}\n',
                encoding='utf-8',
            )

            command = [
                sys.executable,
                str(tmp_crate / 'observations/generate.py'),
                '--check',
                '--self-test',
                '--jobs',
                str(jobs),
            ]
            if timings:
                command.append('--timings')
            result = subprocess.run(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding='utf-8')
            if result.returncode != 0:
                raise ValueError(
                    f'end-to-end --check --self-test control with {outer_name}/README.md and colliding README dirs failed (exit {result.returncode}):\n'
                    f'{result.stderr}\n{result.stdout}'
                )
            if expected_mutations not in result.stdout or expected_consumers not in result.stdout:
                raise ValueError(
                    f'end-to-end --check --self-test control produced unexpected output:\n{result.stdout}\n{result.stderr}'
                )
            if timings:
                print(f'e2e {outer_name}/README.md + colliding README control passed ({jobs} jobs)', file=sys.stderr)
        finally:
            _restore_tree_permissions_best_effort(base)
            if os.name != 'nt' and (staged_crate / 'src/lib.rs').exists():
                try:
                    os.chmod(staged_crate / 'src/lib.rs', 0o644)
                except OSError:
                    pass


def self_test(sources, rows, jobs=1, timings=False, *, dirs=(), extra_files=(), src_root=None):
    artifact_self_test()
    ident_fs_collision_self_test()
    scan_inventory_and_symlink_self_test()
    module_audit_self_test(sources, rows, dirs=dirs, extra_files=extra_files, src_root=src_root)
    if not os.environ.get(_E2E_SELF_TEST_GUARD):
        # Regression check: colliding README-only directories matching both default
        # missing-directory control names must shift both controls onto unused names
        # while keeping the actual missing-directory assertions active.
        chosen = module_audit_self_test(
            sources,
            rows,
            dirs=frozenset(dirs) | {'outer_l2', 'package/outer_probe'},
            extra_files=frozenset(extra_files) | {'outer_l2/README.md', 'package/outer_probe/README.md'},
            src_root=src_root,
        )
        assert chosen['l2_outer'] != 'outer_l2', "control l2_outer collided with real directory 'outer_l2'"
        assert chosen['pkg_rel_outer'] != 'package/outer_probe', (
            "control pkg_rel_outer collided with real directory 'package/outer_probe'"
        )
    mutations=checked_mutations()
    controls=checked_controls(sources)
    if jobs == 1:
        results={
            label: reject_mutation(sources, label, case, dirs=dirs, extra_files=extra_files, src_root=src_root)
            for label, case in mutations.items()
        }
        inventory_check(results, MUTATION_INVENTORY, 'serial mutation')
        check_controls(controls, rows, dirs=dirs, extra_files=extra_files)
    else:
        results=case_pool(rows, mutations, controls, jobs, timings)
    # Preserve the pre-sharding stdout order, regardless of worker completion order.
    for label in mutations:
        print('rejected:', label, '-', results[label]['message'])
    print(f'{len(mutations)} source mutations rejected')
    print('accepted: current production corpus and non-consuming body controls')
    original=outputs(rows)
    try: verify_output('in-memory register', original[0]+'drift', original[0])
    except ValueError: print('rejected: generated register drift (exact byte comparison)')
    else: raise ValueError('audit accepted generated drift')

    assert declarations(sources, dirs=dirs, extra_files=extra_files)==rows, 'mutation audit contaminated the original sources'
    if not os.environ.get(_E2E_SELF_TEST_GUARD):
        readme_dir_e2e_self_test(Path(__file__).resolve().parents[1], rows, jobs, timings)
    if timings:
        print(f'inventory: {len(mutations)} mutations; sha256={inventory_digest()}; {len(controls)} positive controls', file=sys.stderr)


def shard_value(value):
    try:
        index, count = map(int, value.split('/'))
    except ValueError:
        raise argparse.ArgumentTypeError('shard must be i/n (zero-based)')
    if not 1 <= count <= 4 or not 0 <= index < count:
        raise argparse.ArgumentTypeError('shard must satisfy 0 <= i < n <= 4')
    return index, count


def jobs_value(value):
    try:
        jobs=int(value)
    except ValueError:
        raise argparse.ArgumentTypeError('jobs must be an integer from 1 to 4')
    if not 1 <= jobs <= 4:
        raise argparse.ArgumentTypeError('jobs must be from 1 to 4')
    return jobs

def main():
    global _TIMINGS
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check',action='store_true')
    parser.add_argument('--self-test',action='store_true')
    parser.add_argument('--jobs',type=jobs_value,default=min(4, os.cpu_count() or 1),
                        help='mutation workers, 1 for sequential debugging (default: min(4, cores))')
    parser.add_argument('--shard',type=shard_value,help='internal worker/debug slice i/n (zero-based); verified parent rows on stdin')
    parser.add_argument('--no-verify',action='store_true',help=argparse.SUPPRESS)
    parser.add_argument('--timings',action='store_true',help='print timing and inventory details to stderr')
    args=parser.parse_args()
    _TIMINGS=args.timings
    if args.no_verify != (args.shard is not None) or (args.shard is not None and (not args.self_test or args.check)):
        parser.error('--no-verify is only for --self-test --shard i/n workers without --check')
    root=Path(__file__).resolve().parents[1]
    src_root=root/'src'
    sources, source_dirs, extra_files = scan_src_inventory(src_root)
    start=time.perf_counter()
    if args.shard is not None:
        index, count=args.shard
        mutations=checked_mutations()
        controls=checked_controls(sources)
        # The verified parent sends its pristine rows over stdin. Workers never
        # re-audit the pristine tree or share a live recognizer pipe.
        rows=json.load(sys.stdin)
        if not isinstance(rows, list): raise ValueError('expected parent row list')
        for kind, label in shard_cases(mutations, controls)[index::count]:
            if kind == 'mutation':
                item=reject_mutation(
                    sources, label, mutations[label], dirs=source_dirs, extra_files=extra_files, src_root=src_root,
                )
                item['kind']='mutation'
            else:
                accept_control(label, controls[label], rows, dirs=source_dirs, extra_files=extra_files)
                item=dict(kind='positive', label=label, message='accepted')
            print(json.dumps(item))
        if args.timings: print(f'shard {index}/{count} wall: {time.perf_counter()-start:.3f}s', file=sys.stderr)
        return
    print(f'observation gate: cores={os.cpu_count() or 1} jobs={args.jobs}', file=sys.stderr)
    rows=declarations(sources, dirs=source_dirs, extra_files=extra_files)
    values=outputs(rows)
    files=[root/'observation-contracts.md',root/'src/contracts_generated.rs']
    # Verify currency before spending time on mutations, even on the default test path.
    for path,value in zip(files,values):
        if args.check or args.self_test:
            verify_output(path.name, path.read_text(encoding='utf-8') if path.exists() else '', value)
        else: path.write_text(value, encoding='utf-8')
    if args.self_test:
        self_test(
            sources, rows, args.jobs, args.timings, dirs=source_dirs, extra_files=extra_files, src_root=src_root,
        )
    print(f'{len(rows)} declared bounded consumers; register and access audit passed')
    if args.timings:
        print(f'gate wall: {time.perf_counter()-start:.3f}s; units: {unit_audit.cache_info()}', file=sys.stderr)


if __name__=='__main__':
    try: main()
    except (ValueError,AssertionError,OSError,subprocess.SubprocessError) as error:
        print(error,file=sys.stderr);sys.exit(1)
