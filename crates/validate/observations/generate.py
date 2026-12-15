#!/usr/bin/env python3
"""Generate and audit the validator's observation contracts with a fail-closed Rust syntax recognizer.

The audit checks declared collection consumption, typed-accessor bypasses and register drift.
It deliberately does not certify the semantic truth of a declaration; fixtures do that.
"""
from pathlib import Path
import argparse, atexit, hashlib, json, os, re, shutil, subprocess, sys, tempfile, time
from contextlib import ExitStack
from functools import lru_cache, wraps
from collections import Counter

FIELDS = {
    'comment_defs','comment_refs','comment_para_ids','docpr','bookmarks','revisions',
    'footnote_refs','endnote_refs','footnote_defs','endnote_defs','header_refs','footer_refs','style_refs','num_ids',
    'listings','special_notes','content_parts','content_part_exemptions','ink_content_parts',
    'refs','entries','rels','content_types', 'note_listings',
}
BASE_FIELDS = frozenset(FIELDS)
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
    pattern = r'//[^\n]*|/\*|r(#+)?"[\s\S]*?"\1|"(?:\\[\s\S]|[^"\\])*"|\'(?:\\.|[^\'\\])\''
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


def recognizer_request(payload):
    global _RECOGNIZER
    if _RECOGNIZER is None:
        root = Path(__file__).resolve().parents[3]
        manifest = Path(__file__).parent / 'recognizer/Cargo.toml'
        target = Path(os.environ.get('CARGO_TARGET_DIR') or root / 'target/observation-recognizer')
        build_start=time.perf_counter()
        build=subprocess.run(['cargo', 'build', '--locked', '--quiet', '--manifest-path', str(manifest),
                              '--target-dir', str(target), '--message-format=json'],
                             check=True, stdout=subprocess.PIPE, text=True)
        if _TIMINGS: print(f'recognizer build: {time.perf_counter()-build_start:.3f}s', file=sys.stderr)
        executable=recognizer_artifact(build.stdout, manifest)
        directory=tempfile.TemporaryDirectory(prefix='wordcraft-observation-recognizer-')
        try:
            binary=recognizer_binary(executable, directory.name)
            if _TIMINGS: print(f'recognizer artifact: {executable}', file=sys.stderr)
            _RECOGNIZER = subprocess.Popen([str(binary)],
                                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        except BaseException:
            directory.cleanup()
            raise
        atexit.register(stop_recognizer, _RECOGNIZER, directory)
    _RECOGNIZER.stdin.write(json.dumps(payload) + '\n')
    _RECOGNIZER.stdin.flush()
    line = _RECOGNIZER.stdout.readline()
    if not line:
        raise ValueError('syntax recognizer terminated without accepting the sources')
    response = json.loads(line)
    if 'error' in response:
        raise ValueError(response['error'])
    return response['ok']


def recognize(sources):
    """Parse every audited token; an unsupported body or grammar node is an error.

    The helper is a standalone, locked build-time tool, never a validator dependency.
    It stays alive for in-memory self-tests so every mutation uses the real parser.
    """
    return recognizer_request(sources)


@cache_large_text
def top_fn_spans(source):
    """Return top-level function body byte spans and macro-expanded fn names from syn."""
    data = recognizer_request(['fn_spans', source])
    return (
        tuple((name, open_byte, close_byte) for name, open_byte, close_byte in data['fns']),
        tuple(data['macro_fns']),
    )


def _ascii_fn_name(name):
    """Return the unrawed function name, refusing any non-ASCII spelling.

    Function-name identity in replace_in_fn is byte identity over ASCII
    names only — the same admission rule the recognizer applies to macro
    names on the fn_spans path. NFC is the identity on ASCII and every
    canonical decomposition involves a non-ASCII codepoint, so a
    byte-different but canonically equal spelling of an ASCII name always
    contains a non-ASCII codepoint (Kelvin U+212A -> K, NFD/NFC pairs,
    singleton decompositions). Refusing non-ASCII names therefore closes
    the canonical-identity class with a codepoint test — no normalization
    table, and no dependence on the host Python's Unicode version (the
    ASCII set is version-stable).
    """
    raw = name[2:] if name.startswith('r#') else name
    if not raw.isascii():
        raise ValueError(
            f'function name identity cannot be verified: {name!r} is not ASCII'
        )
    return raw


def replace_in_fn(source, fn_name, needle, replacement):
    """Replace the first occurrence of needle inside the sole top-level fn_name body."""
    if not needle:
        raise ValueError(f'empty replacement needle for function {fn_name!r}')
    fns, macro_fns = top_fn_spans(source)
    target = _ascii_fn_name(fn_name)
    if snapshot is None:
        fns, macro_fns, incomplete = top_fn_spans(source, target)
    else:
        fns, macro_fns, incomplete = read_fn_spans(['fn_spans', source, target, path, snapshot])
    if incomplete:
        raise ValueError(
            'fn_spans result is incomplete: the file is outside the admitted '
            'macro surface or reaches a companion that does not match '
            'recognizer/span-companions.manifest, so the function spans cannot be verified'
        )
    for name, _, _ in fns:
        _ascii_fn_name(name)
    for name in macro_fns:
        _ascii_fn_name(name)
    matched_fns = [(name, open_byte, close_byte) for name, open_byte, close_byte in fns
                   if name == target]
    matched_macro_fns = [name for name in macro_fns if name == target]
    total = len(matched_fns) + len(matched_macro_fns)
    if total == 0:
        raise ValueError(f'top-level function {fn_name!r} not found')
    if total > 1:
        raise ValueError(f'multiple top-level definitions of function {fn_name!r}')
    if not matched_fns:
        raise ValueError(f'top-level function {fn_name!r} is macro-expanded and has no direct body span')
    _, open_byte, close_byte = matched_fns[0]
    raw = source.encode('utf-8')
    needle_b = needle.encode('utf-8')
    repl_b = replacement.encode('utf-8')
    if not (0 <= open_byte <= close_byte <= len(raw)):
        raise ValueError(f'invalid body span for function {fn_name!r}')
    body = raw[open_byte:close_byte]
    if needle_b not in body:
        raise ValueError(f'replacement needle not found in function {fn_name!r}')
    return (raw[:open_byte] + body.replace(needle_b, repl_b, 1) + raw[close_byte:]).decode('utf-8')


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
        if name in {"model.rs", "reserved.rs", "contracts_generated.rs"} or name.endswith("_tests.rs"): continue
        FIELDS.update(discovered_fields(text))



@lru_cache(maxsize=256)
def rule_registry(lib_text):
    return frozenset(
        re.findall(r'RuleSpec\s*\{\s*id:\s*"([A-Z0-9-]+)"', lib_text)
        + re.findall(r'SiteGrade\s*\{\s*rule:\s*"([A-Z0-9-]+)"', lib_text)
    )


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
        ('grades.rs', 'absence_suppressed', 'PACKAGE_ABSENCE_RULES'),
        ('lib.rs', 'check_note_pr', 'reverse_ok'),
        ('lib.rs', 'part_reached', 'pkg.reachable_trimmed'),
        ('lib.rs', 'report_malformed', 'pkg.reachable'),
        ('lib.rs', 'report_unknown_story_reachability', 'pkg.reachable'),
        ('lib.rs', 'check_typed_content', 'non_main_owner_rels'),
        ('lib.rs', 'report_unreferenced_comments', 'incomplete_owners'),
        ('grades.rs', 'note_once', 'self.coverage'),
        ('lib.rs', 'check_custom_xml', 'custom_xml_owners'),
        ('lib.rs', 'check_media', 'image_targets'),
        ('scan.rs', 'check_protection', 'k'),
        ('scan.rs', 'check_para_ids', 'state.para_ids'),
        ('scan.rs', 'attr_plain', 'k'),
        ('package.rs', 'is_main_content_type', 'MAIN_CONTENT_TYPES'),
        ('package.rs', 'load', 'xml_parts'),
        ('package.rs', 'classified_xml_parts', 'role_targets'),
        ('package.rs', 'classified_xml_parts', 'alt_chunk_targets'),
        ('package.rs', 'classified_xml_parts', 'office_document_targets'),
        ('package.rs', 'is_xml_part', 'pkg.xml_parts'),
        ('package.rs', 'has_collapsed_name', 'pkg.collapsed_names_lower'),
        ('package.rs', 'could_be', 'values'),
        ('package.rs', 'established', 'values'),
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
    data=dict(re.findall(r'\b(\w+)\s*:\s*"((?:\\.|[^"\\])*)"\s*;',declaration))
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


def declarations(sources):
    rows=[];errors=[]
    providers_text = (Path(__file__).parent / 'representation-contracts.json').read_text()
    providers = json.loads(providers_text)
    seen_providers = set()
    entry_loss_text = (Path(__file__).parent / 'entry-loss-contracts.json').read_text()
    entry_loss = json.loads(entry_loss_text)
    seen_entry_loss = {}
    FIELDS.clear(); FIELDS.update(BASE_FIELDS)
    discover_fields(sources)
    known_rules=rule_registry(sources['lib.rs']) | rule_registry(sources.get('grades.rs', ''))
    audited = {name: text for name, text in sources.items()
               if not name.endswith('_tests.rs') and name not in {'model.rs','reserved.rs','contracts_generated.rs'}}
    recognized = recognize(audited)
    reader_contracts = json.loads((Path(__file__).parent / 'reader-contracts.json').read_text())
    allowed_readers = Counter(json.dumps(r, sort_keys=True) for r in reader_contracts['readers'])
    actual_readers = Counter(json.dumps(r, sort_keys=True) for f in recognized.values() for r in f['readers'])
    for record in actual_readers - allowed_readers:
        reader = json.loads(record)
        errors.append(f"{reader['type']}: unauthorized reader derive {reader['derive']} or changed representation/DTO field shape")
    FIELDS.update(f for file in recognized.values() for f in file['collection_fields'])
    enum_variants = [v for file in recognized.values() for v in file['enum_variants']]
    field_key=frozenset(FIELDS); variant_key=tuple(enum_variants); rule_key=tuple(sorted(known_rules))
    for name,text in sorted(sources.items()):
        if name.endswith('_tests.rs') or name in {'model.rs','reserved.rs','contracts_generated.rs'}:
            continue
        for module in recognized[name]['modules']:
            if module + '.rs' not in sources:
                errors.append(f'{name}: external module {module} has no supplied audited source or explicit excluded table/test/policy source')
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
        'The gate enforces fail-closed syntax recognition over the production Rust in `src/lib.rs`, `src/observed.rs`, `src/ownership.rs`, `src/package.rs`, `src/resolution.rs`, and `src/scan.rs`. Inline `#[cfg(test)]` modules, separate test files, generated policy, and the non-consuming `model.rs`/`reserved.rs` tables are outside this boundary.\n'
        'Every item, expression body and pattern in those files must match the closed grammar in `observations/recognizer/src/main.rs`; unsupported syntax fails. External module declarations must resolve to a supplied source file or an explicit table/test/policy exclusion. Functions and impl methods, nested closures, const/static initializers, discriminants and type-level expressions are audited. Named-field patterns in binding, parameter, closure, match and assignment positions, pattern macros, traits and unaudited item/body kinds are rejected. Raw identifiers are normalized before footprint and registry checks.\n'
        'Single-arm item macro templates with ident/literal fragments and no repetition are instantiated and audited, both at definition and invocation; all other definitions and item macros fail. `observation_contract!` must expand to no code. The recognized `format!`, `vec!`, `matches!` and `debug_assert!` argument grammars (unqualified or canonical `std::` paths only) are parsed and traversed, including their patterns and nested bodies; other expression macros and local definitions/imports shadowing these standard macros and glob imports fail. Named collection fields are discovered from recognized expansions too. Footprint identifiers retain complete Unicode identifiers, including combining marks; Python word boundaries are not Rust identifier boundaries.\n'
        'Exact declared lexical footprints cover structural adapters and collection-typed locals; enum values alone do not trigger a collection declaration. Private representation providers have explicit signature/footprint contracts in `observations/representation-contracts.json`, with no file-wide function exemption. Macro instances with identical normalized bodies/headers/contracts share a register row. Package helper imports, module aliases and local function bindings are resolved in the closed grammar. Entry lookups carry Resolution; absence requires an explicit Absent arm, with Unknown separate. Literal Absent construction is sealed to resolution.rs, discovered lookups must consult both entry-loss states, and producer/conservative state predicates are pinned in observations/entry-loss-contracts.json. Raw iterator/map absence cannot be laundered by a contract. Value-level polarity decisions are not audited by the gate: equality against a `Resolution` variant (S1/I7), and branching on its `Debug` rendering (the type has `Debug`, not `Display`), are accepted even when the branch is inverted. The gate still traverses arm bodies syntactically and rejects unsupported shapes; the exception is the body\'s truth value, not the body\'s syntax. The suite catches these forms only where a wired site is covered by a test; an uncalled helper (S10) changes no verdict. Fixtures check semantic truth; this is not general Rust name resolution or a whole-program dataflow proof.\n'
        'Reader derives requested in audited files are enforced by canonical identity (Debug, serde::Serialize and serde::Deserialize), including qualified and renamed imports. Exact type+derive+field/generic shapes, including the existing package/registry representation readers, are recorded in `observations/reader-contracts.json`; new pairs and added registry fields fail closed. The existing DTO pairs and representation pairs are listed below. Build scripts, compiler implementations and expansions not requested by these audited files remain outside this boundary. Other attribute macros and `cfg_attr` fail. The closed inert codegen list is `inline`, `inline(always)`, `inline(never)`, and `cold`; cfg and derives retain their separate traversed/identity-checked treatment. Serde field attributes are not inert. Named-field bindings and trait items/default bodies remain rejected. Rust privacy seals the observation representation. The standalone locked recognizer is build-time tooling and does not enter validator/WASM dependencies.\n'
        'Only `check_custom_xml` (CUSTOMXML-SCHEMA) and `report_unreferenced_comments` (informational coverage) may consult PackageRegistryContext.\n'
        'That context admits established-unowned declarations to the primary package registry; it never grants story ownership.\n'
        'Duplicate relationship IDs bind the first XML declaration in every reference path; swapping duplicates changes binding evidence.\n\n'
        '| Helper | Rules/conclusion | Collections/accessors | Intentional scope | Incompleteness causes | Fallback | Unknown package identity |\n'
        '|---|---|---|---|---|---|---|\n')
    policy = json.loads((Path(__file__).parent / 'reader-contracts.json').read_text())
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
      'new undeclared accessor': ('lib.rs',lambda s:s.replace('acc.ran("CUSTOMXML-SCHEMA");','acc.ran("CUSTOMXML-SCHEMA"); let _ = new_collection.prefix();',1)),
      'raw membership bypass': ('lib.rs',lambda s:s.replace('acc.ran("CUSTOMXML-SCHEMA");','acc.ran("CUSTOMXML-SCHEMA"); let absent = !raw.contains(&1);',1)),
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
      'R18 obsolete Option absence': ('lib.rs', lambda s: re.sub(r'if match package::canonical_entry\(pkg, target\) \{.*?\n            \} \{', 'if package::canonical_entry(pkg, target).is_none() {', s, count=1, flags=re.S)),
      'R18 raw iterator absence': ('package.rs', lambda s: s+'\nfn unregistered_absence(entries: &[Entry], name: &str) -> bool { !entries.iter().any(|entry| entry.name == name) }'),
      'R18 contracted raw iterator absence': ('package.rs', lambda s: s+\
          '\nfn unregistered_absence(entries: &[Entry], name: &str) -> bool { observation_contract! { rules: "-"; collections: "field.entries*1"; scope: "x"; loss: "x"; fallback: "x"; package_loss: "independent"; } !entries.iter().any(|entry| entry.name == name) }'),
      'R18 helper-mediated absence': ('lib.rs', lambda s: s+'\nfn unregistered_absence(pkg: &Package, name: &str) -> bool { entry_by_name(pkg, name).is_none() }'),
      'R18 raw slice alias': ('package.rs', lambda s: s+'\ntype HiddenEntries = [Entry]; fn unregistered_absence(entries: &HiddenEntries, name: &str) -> bool { !entries.iter().any(|entry| entry.name == name) }'),
      'R18 fabricated absence': ('package.rs', lambda s: s+'\nfn invented() -> Resolution<()> { Resolution::Absent }'),
      'R18 fabricated completeness': ('package.rs', lambda s: s.replace('Resolution::discovered(canonical_indexed(pkg, name), !pkg.entries_truncated && !pkg.identity_incomplete)', 'Resolution::discovered(canonical_indexed(pkg, name), true)', 1)),
      'R18 Unknown-or-Absent': ('lib.rs', lambda s: s.replace('Resolution::Absent => true,\n                Resolution::Unknown(_) => false,', 'Resolution::Absent | Resolution::Unknown(_) => true,', 1)),
      'R18 missing Unknown': ('lib.rs', lambda s: replace_in_fn(s, 'check_rels', '                Resolution::Unknown(_) => false,\n', '')),
      'R18 direct state deletion': ('lib.rs', lambda s: s.replace('pkg.entries_truncated || pkg.identity_incomplete', 'pkg.identity_incomplete', 1)),
      'R18 direct state negation': ('lib.rs', lambda s: s.replace('pkg.entries_truncated || pkg.identity_incomplete', '!pkg.entries_truncated || pkg.identity_incomplete', 1)),
      'R18 discovery complete deletion': ('lib.rs', lambda s: s.replace('!pkg.entries_truncated\n        && !pkg.identity_incomplete', '!pkg.identity_incomplete', 1)),
      'R18 discovery complete negation': ('lib.rs', lambda s: s.replace('!pkg.entries_truncated\n        && !pkg.identity_incomplete', 'pkg.entries_truncated\n        && !pkg.identity_incomplete', 1)),
      'R18 reader assembly limit inversion': ('package.rs', lambda s: s.replace('zip.len() > limits.entries', 'zip.len() < limits.entries', 1)),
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
    mutations['R18 local Resolution matches else collapse'] = ('lib.rs', lambda s: re.sub(r'if match package::canonical_entry\(pkg, target\) \{.*?\n            \} \{', 'if { let outcome = package::canonical_entry(pkg, target); if matches!(outcome, Resolution::One(_)) { false } else { true } } {', s, count=1, flags=re.S))
    for ty in ['Resolution<String>', 'HiddenResolution']:
        mutations['R18 Resolution parameter collapse '+ty] = ('lib.rs', lambda s,t=ty: s+'\ntype HiddenResolution = Resolution<String>; fn unregistered_resolution_absence(value: '+t+') -> bool { match value { Resolution::One(_) => false, Resolution::Absent | Resolution::Unknown(_) => true, Resolution::Ambiguous(_) => false } }')
    mutations['R18 Resolution Self collapse'] = ('resolution.rs', lambda s: s+'\nimpl<T> Resolution<T> { fn unregistered_resolution_absence(&self) -> bool { match self { Self::One(_) => false, Self::Absent | Self::Unknown(_) => true, Self::Ambiguous(_) => false } } }')
    mutations['R18 aliased bool cannot launder raw absence'] = ('package.rs', lambda s: s+'\ntype HiddenVerdict = (bool); fn unregistered_return_alias(entries: &[Entry], name: &str) -> HiddenVerdict { observation_contract! { rules: "-"; collections: "-"; scope: "raw absence control"; loss: "entry prefix"; fallback: "skip unknown"; package_loss: "independent"; } !entries.iter().any(|entry| entry.name == name) }')
    mutations['R18 opaque function cannot collapse package Resolution'] = ('lib.rs', lambda s: re.sub(r'if match package::canonical_entry\(pkg, target\) \{.*?\n            \} \{', 'if opaque_verdict(package::canonical_entry(pkg, target)) {', s, count=1, flags=re.S)+'\nfn opaque_verdict<T>(_value: T) -> bool { true }')
    # The new-accessor mutation must introduce a different access kind to test exact declaration matching.
    mutations['new undeclared accessor']=('lib.rs', lambda s:s.replace('acc.ran("CUSTOMXML-SCHEMA");','acc.ran("CUSTOMXML-SCHEMA"); let _ = new_collection.retain_budget(n, cap);',1))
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
    'new undeclared accessor': "lib.rs::check_custom_xml: declared collections differ from bounded accesses: declared=['access.into_complete_set*2', 'access.missing*1', 'field.content_types*3', 'field.contexts*2', 'field.entries*3', 'lookup.content_unavailable*1', 'parser.parse_attached_schemas*1', 'parser.parse_custom_xml_schemas*1', 'type.CompleteSet*1', 'type.HashSet*3', 'type.Observed*2', 'type.Vec*3'], used=['access.into_complete_set*2', 'access.missing*1', 'access.retain_budget*1', 'field.content_types*3', 'field.contexts*2', 'field.entries*3', 'lookup.content_unavailable*1', 'parser.parse_attached_schemas*1', 'parser.parse_custom_xml_schemas*1', 'type.CompleteSet*1', 'type.HashSet*3', 'type.Observed*2', 'type.Vec*3']",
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
    'R18 fabricated completeness': 'package.rs::canonical_entry: literal true is not package completeness evidence',
    'R18 Unknown-or-Absent': 'lib.rs::check_rels: absence polarity: package lookup Unknown must have an explicit separate unguarded arm; catch-all/Absent collapse is forbidden',
    'R18 missing Unknown': 'lib.rs::check_rels: package Resolution match must explicitly cover One, Absent, Unknown and Ambiguous',
    'R18 direct state deletion': 'lib.rs::has_unique_rels_owner: entry-loss predicate differs from its named conservative/lookup contract',
    'R18 direct state negation': 'lib.rs::has_unique_rels_owner: entry-loss predicate differs from its named conservative/lookup contract',
    'R18 discovery complete deletion': 'lib.rs::ownership_discovery_complete: entry-loss predicate differs from its named conservative/lookup contract',
    'R18 discovery complete negation': 'lib.rs::ownership_discovery_complete: entry-loss predicate differs from its named conservative/lookup contract',
    'R18 reader assembly limit inversion': 'package.rs::load: entry-loss predicate differs from its named conservative/lookup contract',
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


def reject_mutation(sources, label, case):
    name, mutation = case
    changed=dict(sources); changed[name]=mutation(changed[name])
    if changed[name] == sources[name]:
        raise ValueError('mutation did not change source: '+label)
    try:
        declarations(changed)
    except ValueError as error:
        message = str(error).splitlines()[0] if str(error) else ''
        if not message.strip():
            raise ValueError('mutation has no rejection message: '+label)
        expected = EXPECTED_REJECTIONS[label]
        if message != expected:
            raise ValueError(f'mutation rejected with unexpected diagnostic for {label}: got {message!r}, expected {expected!r}')
        return dict(label=label, message=message)
    raise ValueError('audit accepted mutation: '+label)


def accept_control(label, case, rows):
    changed, presence = case
    actual = declarations(changed)
    if presence:
        assert len(actual) == len(rows)+1, label
        assert next(r for r in actual if r['helper'] == 'lib.rs::declared_presence')['collections'] == 'access.prefix*1', label
    else:
        assert actual == rows, label


def check_controls(controls, rows):
    for label, case in controls.items():
        accept_control(label, case, rows)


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


def span_admission_fix1_cases(target):
    attributed_target = (
        '#[cfg(not(test))]\nuse core::mem::size_of as check_rels;\n{attribute}\n'
        'fn check_rels() {{\n'
        '    enum Resolution {{ Unknown(u8), Absent }}\n'
        '    let x = Resolution::Absent;\n    let _ = match x {{\n'
        '                Resolution::Unknown(_) => false,\n'
        '                Resolution::Absent => true,\n                _ => true,\n    }};\n}}\n'
        '#[cfg(not(test))]\nconst _: () = assert!(check_rels::<u8>() == 1);\n'
    )
    for label, attribute in (
        ('qualified', '#[core::prelude::v1::test]'),
        ('renamed', 'use core::prelude::v1::test as mark;\n#[mark]'),
        ('plain', '#[test]'),
    ):
        for snapshot in (None, {}):
            yield f'B1 {label}', attributed_target.format(attribute=attribute), snapshot, True

    bad = 'macro_rules! bad { ($($n:ident)*) => { $(fn $n() {})* }; }\n'
    export = '#[macro_export] macro_rules! exported { () => {}; }'
    for label, prelude, companions in (
        ('statement', bad + 'fn f() { assert!({ bad!(x); true }); }', {}),
        ('output', bad + 'macro_rules! w { () => { fn f(){ let _ = format!("{}", { bad!(x); 1 }); } }; }\nw!();', {}),
        ('module', 'fn f(){assert!({ #[path="sub.rs"] mod sub; true });}', {'src/sub.rs': export}),
        ('include', 'fn f(){assert!({ include!("sub.rs"); true });}', {'src/sub.rs': '{' + export + '}'}),
        ('raw cfg', 'fn f(){assert!({ #[r#cfg(any())] println!(); true });}', {}),
    ):
        for snapshot in (None, companions):
            yield f'M1 {label}', prelude + '\n' + target, snapshot, True

    for name, declaration, assertion, child, extra in (
        ('thread_local', 'pub const fn generated() -> usize { 7 }', 'const _: () = assert!(sub::generated()==7);',
         'thread_local!{ static X: u8 = 0; }', {}),
        ('include', 'pub const fn generated() -> usize { 7 }', 'const _: () = assert!(sub::inner::generated()==7);',
         'pub mod inner { include!("empty.rs"); }', {'src/empty.rs': ''}),
        ('println', '$(fn $t(){})*', '', 'fn f(){ println!(x); x(); }', {}),
    ):
        prelude = f'macro_rules! {name} {{ ($($t:tt)*) => {{ {declaration} }}; }}\nmod sub;\n'
        if assertion:
            prelude += assertion + '\n'
        yield f'M2 {name}', prelude + target, {'src/sub.rs': child, **extra}, True

    yield ('M2 repeated path with new conflicts', 'mod a; mod b;\n' + target,
           {'src/a.rs': '#[path="shared.rs"] mod shared;',
            'src/b.rs': 'macro_rules! println { ($($t:tt)*) => {}; } #[path="shared.rs"] mod shared;',
            'src/shared.rs': 'fn f() { println!("x"); }'}, True)

    for calls in ('include!("other.rs"); go!();', 'go!(); include!("other.rs");'):
        prelude = f'macro_rules! go {{ () => {{}}; }}\nmod y {{ {calls} }}\n'
        for text in ('use std::*;', 'use std::fmt as go;', 'use std::fmt as K;', ''):
            # The clean splice is not a manifest-pinned file, so it refuses too.
            yield f'M3 {calls} {text or "clean"}', prelude + target, {'src/other.rs': text}, True

    conditional = 'fn f(){ #[cfg(any())] println!("x"); }'
    yield 'M4 direct', conditional + '\n' + target, None, True
    for child in (conditional, 'fn f(){ #[r#cfg_attr(all(),cfg(any()))] assert!(true); }'):
        yield f'M4 {child}', 'mod sub;\n' + target, {'src/sub.rs': child}, True
    platform_guard = '#[cfg(unix)] assert!(true);'
    # The former cfg(unix) test exception is gone with companion scanning:
    # an unlisted companion refuses whatever it contains.
    for fn_attr, mod_attr in (('', ''), ('#[test]', ''), ('', '#[cfg(test)]'), ('#[test]', '#[cfg(test)]')):
        yield ('M4 platform guard', mod_attr + '\nmod sub;\n' + target,
               {'src/sub.rs': f'{fn_attr} fn f() {{ {platform_guard} }}'}, True)

    # A definition carrying the `macro_rules` ident anywhere refuses (#10829
    # G1), even inside stringify!: a root can shadow stringify with a
    # forwarding macro, so the tokens are not known to stay data.
    yield ('Minor stringify', 'macro_rules! bad { ($($t:tt)*) => {stringify!(macro_rules! x);}; }\n' + target, None, True)
    yield ('Minor grouped self', 'use std::fmt::{{self}}; macro_rules! fmt { () => {}; } fmt!();\n' + target, None, True)


def span_admission_fix1_self_test(target, needle):
    for label, source, snapshot, incomplete in span_admission_fix1_cases(target):
        request = ['fn_spans', source, 'check_rels']
        if snapshot is not None:
            request += ['src/lib.rs', snapshot]
        assert read_fn_spans(request)[2] is incomplete, f'{label}: wrong completeness flag (snapshot={snapshot is not None})'
        mutation = checked_mutations(snapshot)['R18 missing Unknown'][1]
        if not incomplete:
            assert mutation(source) == source.replace(needle, '', 1), f'{label}: wrong R18 edit'
            continue
        try:
            mutation(source)
        except ValueError as error:
            assert 'incomplete' in str(error), f'{label}: {error}'
        else:
            raise AssertionError(f'{label}: R18 edited an incomplete source')


SPAN_TARGET = (
    'fn check_rels() {\n'
    '    enum Resolution { Unknown(u8), Absent }\n'
    '    let x = Resolution::Absent;\n'
    '    let _ = match x {\n'
    '                Resolution::Unknown(_) => false,\n'
    '                Resolution::Absent => true,\n'
    '                _ => true,\n'
    '    };\n'
    '}\n'
)
SPAN_NEEDLE = '                Resolution::Unknown(_) => false,\n'


def span_manifest_cases():
    """Confirmation-review round 2 reproductions (N1, N2, N3, N7, N9): each
    reaches a companion that is not pinned in recognizer/span-companions.manifest
    and must refuse. Each is (label, root path, source, snapshot)."""
    n1_a = ('macro_rules! new { ($($a:ident,$m:ident)*) => { $(#[$a] $m! danger { () => { u8 } })* }; } '
            'pub(crate) use new as println;')
    yield ('N1 glob-supplied discarded macro', 'src/lib.rs',
           '#![no_std]\nmod a;\n#[cfg(test)] mod sub;\n#[cfg(all(test,unix))] fn proof() -> danger!{} {7}\n' + SPAN_TARGET,
           {'src/a.rs': n1_a,
            'src/sub.rs': 'use crate::a::*; #[test] fn t(){#[cfg(unix)] println!(macro_export,macro_rules);}'})
    yield ('N2 import inside thread_local', 'src/lib.rs', 'mod sub; mod a;\n' + SPAN_TARGET,
           {'src/a.rs': 'macro_rules! new { ($($t:ident)*) => { $(fn $t() -> u8 {7})* }; } pub(crate) use new;',
            'src/sub.rs': 'thread_local!{static X: u8 = {use crate::a::new as println; println!(x); x() };}'})
    for alias in ('use std::fmt as go;', 'use std::*;', 'use std::fmt as K;'):
        yield (f'N2 standalone {alias}', 'src/lib.rs', 'mod sub;\n' + SPAN_TARGET,
               {'src/sub.rs': f'macro_rules! go {{ () => {{}}; }}\nthread_local!{{static X: u8 = {{ {alias} go!(); 0 }};}}'})
    for lib, child in (
        ('macro_rules! println { ($($n:ident)*) => { $(fn $n() {})* }; } mod sub;', 'fn f(){ println!(x); x(); }'),
        ('macro_rules! observation_contract { ($caf\u00e9:ident) => {}; } mod sub;', 'fn f(){ observation_contract!(x); }'),
    ):
        source = child + '\n' + SPAN_TARGET
        snapshot = {'src/lib.rs': lib.replace(' mod sub;', '\nmod sub;'), 'src/sub.rs': source}
        yield (f'N3 child-directed {child}', 'src/sub.rs', source, snapshot)
    for nested in ('struct X; impl X {fn f(){#[cfg(unix)] assert!(true);}}', 'trait T {fn f(){#[cfg(unix)] assert!(true);}}'):
        yield (f'N7 {nested}', 'src/lib.rs', '#[cfg(test)] mod sub;\n' + SPAN_TARGET, {'src/sub.rs': f'#[test] fn t(){{{nested}}}'})
    chain = {'src/s.rs': '#[path="leaf.rs"] mod leaf;', 'src/leaf.rs': ''}
    chain.update({f'src/n{i}.rs': f'#[path="n{i + 1}.rs"] mod m;' for i in range(1, 31)})
    chain['src/n31.rs'] = '#[path="s.rs"] mod m;'
    yield ('N9 cached companion depth', 'src/lib.rs', '#[path="s.rs"] mod s; mod n1;\n' + SPAN_TARGET, chain)


def read_sources(root):
    """Snapshot the audited inputs and their test support, as rustc compiles
    them: raw UTF-8 bytes, never universal-newline text, so a CR or CRLF in a
    pinned file changes its manifest hash (#10829 M-1). The recognizer reads
    only supplied bytes and refuses module/include edges it cannot inspect."""
    sources = {p.name: p.read_bytes().decode('utf-8') for p in (root/'src').glob('*.rs')}
    span_sources = {f'src/{name}': text for name, text in sources.items()}
    span_sources.update({p.relative_to(root).as_posix(): p.read_bytes().decode('utf-8')
                         for p in (root/'tests/common').glob('*.rs')})
    return sources, span_sources


def span_manifest_self_test(lib, span_sources, root):
    """Companions are admitted only by exact (path, sha256) match against the
    tracked manifest. Drift in one byte of a pinned file, direct or transitive,
    refuses R18; restoring the byte admits it again."""
    def r18(snapshot, source=lib):
        return checked_mutations(snapshot)['R18 missing Unknown'][1](source)

    def refuses(label, snapshot, source=lib):
        try:
            r18(snapshot, source)
        except ValueError as error:
            assert 'incomplete' in str(error), f'{label}: {error}'
        else:
            raise AssertionError(f'{label}: R18 edited past the span companion manifest')

    pristine = r18(span_sources)
    for path in ('src/evidence_audit_tests.rs', 'tests/common/raw_zip.rs'):
        text = span_sources[path]
        index = next(i for i in range(len(text) // 2, len(text)) if text[i].isascii() and text[i].isalpha())
        drifted = dict(span_sources, **{path: text[:index] + text[index].swapcase() + text[index + 1:]})
        assert len(drifted[path].encode()) == len(text.encode()), path
        assert read_fn_spans(['fn_spans', lib, 'check_rels', 'src/lib.rs', drifted])[2] is True, f'drift {path}'
        refuses(f'one-byte drift in {path}', drifted)
        restored = dict(drifted, **{path: text})
        assert read_fn_spans(['fn_spans', lib, 'check_rels', 'src/lib.rs', restored])[2] is False, f'restore {path}'
        assert r18(restored) == pristine, f'restored {path}: R18 edit changed'
    appended = dict(span_sources)
    appended['src/contract_tests.rs'] += '\nmacro_rules! go { () => {}; }\nthread_local!{static X: u8 = { use std::fmt as go; go!(); 0 };}\n'
    refuses('N2 appended to the real contract_tests.rs', appended)
    extended = lib.replace('\nmod xml;\n', '\nmod xml;\nmod extra;\n', 1)
    assert extended != lib, 'library module list moved'
    refuses('new unlisted module edge', dict(span_sources, **{'src/extra.rs': ''}), extended)

    # A synthetic root reaching a pinned corpus file through its pinned edge
    # is still admitted and edited; an unlisted edge kind to it is not.
    for prelude, expect in (('mod observed;\n', True), ('mod y { include!("observed.rs"); }\n', False)):
        source = prelude + SPAN_TARGET
        if expect:
            assert r18(span_sources, source) == source.replace(SPAN_NEEDLE, '', 1), prelude
        else:
            refuses(f'pinned file through an unlisted edge: {prelude!r}', span_sources, source)

    # G1: a root definition that forwards `macro_export`/`macro_rules` as
    # plain tokens mints a macro when a pinned companion calls it, so the
    # root can consume a macro the recognizer never sees.
    mk = 'macro_rules! mk { ($a:ident $m:ident) => { #[$a] $m! danger { () => { u8 } } }; }\n'
    for shadow, module in (('env', 'contract_tests'), ('assert', 'observed')):
        source = (mk + f'macro_rules! {shadow} {{ ($($t:tt)*) => {{{{ mk!(macro_export macro_rules); "." }}}}; }}\n'
                  f'mod {module};\n#[cfg(test)] fn proof() -> danger!{{}} {{7}}\n' + SPAN_TARGET)
        snapshot = dict(span_sources, **{'src/lib.rs': source})
        assert read_fn_spans(['fn_spans', source, 'check_rels', 'src/lib.rs', snapshot])[2] is True, f'G1 {shadow}'
        refuses(f'G1 root {shadow} shadow minting through {module}', snapshot, source)

    # G2: only the canonical spelling of a listed path is admitted. rustc
    # resolves `x/../package.rs` through the filesystem, where a symlinked x
    # reaches an unpinned file, so non-canonical spellings refuse. `..` is
    # admitted only as a leading run: the real test companions reach
    # tests/common/ as `../tests/common/...`, and stay admitted.
    proof = '#[cfg(test)] fn proof() -> danger!{} {7}\n'
    canonical = '#[path="package.rs"] mod package;\n' + SPAN_TARGET
    assert r18(span_sources, canonical) == canonical.replace(SPAN_NEEDLE, '', 1), 'canonical #[path]'
    for spelling in ('x/../package.rs', './package.rs', './/package.rs', 'x\\\\..\\\\package.rs'):
        source = f'#[path="{spelling}"] mod package;\n' + proof + SPAN_TARGET
        refuses(f'G2 #[path={spelling!r}]', span_sources, source)
    for path in ('./src/lib.rs', 'src/x/../lib.rs', 'src//lib.rs'):
        assert read_fn_spans(['fn_spans', lib, 'check_rels', path, span_sources])[2] is True, f'G2 request path {path}'
    for path, target in (('src/glossary_descendant_tests.rs', '../tests/common/mod.rs'),
                         ('src/glossary_tests.rs', '../tests/common/mod.rs'),
                         ('src/resolution_tests.rs', '../tests/common/mod.rs'),
                         ('src/zip_name_tests.rs', '../tests/common/raw_zip.rs')):
        source = span_sources[path]
        assert f'#[path = "{target}"]' in source, f'G2 leading-.. control moved: {path}'
        assert read_fn_spans(['fn_spans', source, None, path, span_sources])[2] is False, f'G2 leading .. in {path}'

    # m-1: a request directed at a companion is admitted only when the
    # snapshot's src/lib.rs is the root pinned for the tree it claims.
    child = 'src/zip_name_tests.rs'
    text = span_sources['src/lib.rs']
    index = next(i for i in range(len(text) // 2, len(text)) if text[i].isascii() and text[i].isalpha())
    for label, parent in (('one-byte drift', text[:index] + text[index].swapcase() + text[index + 1:]),
                          ('appended item', text + '\nmacro_rules! go { () => {}; }\n'), ('absent', None)):
        snapshot = dict(span_sources, **{'src/lib.rs': parent})
        if parent is None:
            del snapshot['src/lib.rs']
        assert read_fn_spans(['fn_spans', span_sources[child], None, child, snapshot])[2] is True, f'm-1 root {label}'

    # M-1: the snapshot hashes the bytes rustc compiles. A CR or CRLF where a
    # pinned file has LF changes the hash and refuses; restoring LF admits.
    with tempfile.TemporaryDirectory() as scratch:
        scratch = Path(scratch)
        for part in ('src', 'tests/common'):
            (scratch/part).mkdir(parents=True)
            for file in (root/part).glob('*.rs'):
                shutil.copyfile(file, scratch/part/file.name)
        assert read_sources(scratch)[1] == span_sources, 'M-1 snapshot copy differs'
        target = scratch/'src/contract_tests.rs'
        pinned = target.read_bytes()
        assert b'\r' not in pinned and b'\n' in pinned, 'M-1 pinned file is not LF'
        for label, newline in (('CRLF', b'\r\n'), ('lone CR', b'\r')):
            target.write_bytes(pinned.replace(b'\n', newline, 1))
            carried = read_sources(scratch)[1]
            assert read_fn_spans(['fn_spans', lib, 'check_rels', 'src/lib.rs', carried])[2] is True, f'M-1 {label}'
            refuses(f'M-1 {label} in a pinned companion', carried)
            target.write_bytes(pinned)
            restored = read_sources(scratch)[1]
            assert read_fn_spans(['fn_spans', lib, 'check_rels', 'src/lib.rs', restored])[2] is False, f'M-1 {label} restored'
            assert r18(restored) == pristine, f'M-1 {label} restored: R18 edit changed'

    for label, path, source, snapshot in span_manifest_cases():
        assert read_fn_spans(['fn_spans', source, 'check_rels', path, snapshot])[2] is True, label
        try:
            replace_in_fn(source, 'check_rels', SPAN_NEEDLE, '', path=path, snapshot=snapshot)
        except ValueError as error:
            assert 'incomplete' in str(error), f'{label}: {error}'
        else:
            raise AssertionError(f'{label}: R18 edited an unlisted companion')


def replace_in_fn_self_test(mutations):
    _, r18_missing_unknown = mutations['R18 missing Unknown']
    needle = '                Resolution::Unknown(_) => false,\n'
    other_with_needle = (
        'fn other(x: Resolution) -> bool {\n'
        '    match x {\n'
        + needle
        + '                Resolution::Absent => true,\n'
        '    }\n'
        '}\n'
    )
    continued_string = (
        'enum Resolution { Unknown(u8), Absent }\n'
        'fn check_rels() {\n'
        '    let _ = "first\\\n'
        '             second";\n'
        '}\n'
        'fn other(x: Resolution) -> bool {\n'
        '    let _ = "ok";\n'
        '    match x {\n'
        + needle
        + '                Resolution::Absent => true,\n'
        '    }\n'
        '}\n'
    )
    continued_string_crlf = continued_string.replace('first\\\n', 'first\\\r\n')
    fake_fn_in_continued_string = (
        'const FAKE: &str = "prefix\\\n'
        'fn check_rels() {\n'
        + needle
        + '}";\n'
    )
    fake_fn_with_real_fn = fake_fn_in_continued_string + 'fn check_rels() {}\n'
    macro_sig_only = (
        'macro_rules! ty { ($($t:tt)*) => { bool } }\n'
        'fn check_rels() -> ty!{\n'
        + needle
        + '} {\n'
        '    true\n'
        '}\n'
    )
    macro_where_only = (
        'fn check_rels<T>() where ty!{\n'
        + needle
        + '}: Copy {\n'
        '    let _ = ();\n'
        '}\n'
    )
    absent_fn = other_with_needle
    absent_in_body = 'fn check_rels() {}\n' + other_with_needle
    never_lrm_redirect = (
        'enum Resolution { Unknown(u8), Absent }\n'
        'fn check_rels() -> \u200e! { loop {} }\n'
        + other_with_needle
    )
    never_rlm_redirect = (
        'enum Resolution { Unknown(u8), Absent }\n'
        'fn check_rels() -> \u200f! { loop {} }\n'
        + other_with_needle
    )
    never_ls_const_redirect = (
        'enum Resolution { Unknown(u8), Absent }\n'
        'fn check_rels() -> *\u2028const ! { loop {} }\n'
        + other_with_needle
    )
    never_nel_redirect = (
        'enum Resolution { Unknown(u8), Absent }\n'
        'fn check_rels() -> \u0085! { loop {} }\n'
        + other_with_needle
    )
    never_ps_mut_redirect = (
        'enum Resolution { Unknown(u8), Absent }\n'
        'fn check_rels() -> *\u2029mut ! { loop {} }\n'
        + other_with_needle
    )
    macro_sig_only_lrm = macro_sig_only.replace('ty!{', 'ty!\u200e{')
    macro_sig_only_rlm = macro_sig_only.replace('ty!{', 'ty!\u200f{')

    match_head = '    match x {\n'
    match_tail = '                Resolution::Absent => true,\n    }\n}\n'
    nested_check_rels = (
        'fn check_rels(x: Resolution) -> bool {\n'
        + match_head
        + needle
        + match_tail
    )
    nested_wrapper = 'fn wrapper() {\n' + nested_check_rels + '}\n'
    nested_wrapper_and_empty = nested_wrapper + 'fn check_rels() {}\n'
    shebang_lf_empty = '#!/bin/sh # }\n' + nested_wrapper_and_empty
    shebang_crlf_empty = '#!/bin/sh # }\r\n' + nested_wrapper_and_empty
    inner_attr_not_shebang_empty = '#!/* } */\n[allow(unused)]\n' + nested_wrapper_and_empty
    raw_ident_dup = '#[cfg(any())]\n' + nested_check_rels + 'fn r#check_rels() {}\n'
    lit_suffix_1r = (
        'fn check_rels() { let _ = stringify!(1r"\\""); }\n'
        + other_with_needle
    )
    lit_suffix_1br = (
        'fn check_rels() { let _ = stringify!(1br"\\""); }\n'
        + other_with_needle
    )
    lit_suffix_hex_1br = (
        'fn check_rels() { let _ = stringify!(0x1br"\\""); }\n'
        + other_with_needle
    )
    double_bom = '\ufeff\ufeff' + nested_check_rels
    multibyte_char_escape = (
        'fn check_rels() { let _ = [\'\\x00\',\'"\']; }\n'
        + other_with_needle
    )
    macro_dup = (
        'macro_rules! make { ($name:ident) => { fn $name() {} }; }\n'
        'make!(check_rels);\n'
        '#[cfg(any())]\n'
        + nested_check_rels
    )
    macro_sole = (
        'macro_rules! make { ($name:ident) => { fn $name() {} }; }\n'
        'make!(check_rels);\n'
    )
    two_spelling_macro = (
        'macro_rules! cafe\u0301 { ($n:ident) => { fn other() {} }; }\n'
        'macro_rules! caf\u00e9 { ($n:ident) => { fn $n() {} }; }\n'
        'cafe\u0301!(check_rels);\n'
        '#[cfg(any())]\n'
        + nested_check_rels
    )
    ascii_macro_shadow = (
        'macro_rules! make { ($n:ident) => { fn $n() {} }; }\n'
        '#[cfg(any())]\n'
        'macro_rules! make { ($n:ident) => { fn other() {} }; }\n'
        'make!(check_rels);\n'
        '#[cfg(any())]\n'
        + nested_check_rels
    )
    non_ascii_macro_invoke_mismatch = (
        'macro_rules! caf\u00e9 { ($n:ident) => { fn $n() {} }; }\n'
        'cafe\u0301!(check_rels);\n'
        '#[cfg(any())]\n'
        + nested_check_rels
    )
    non_ascii_macro_wrapped_mismatch = (
        'macro_rules! caf\u00e9 { ($n:ident) => { fn $n() {} }; }\n'
        'macro_rules! wrap { ($n:ident) => { cafe\u0301!($n); }; }\n'
        'wrap!(check_rels);\n'
        '#[cfg(any())]\n'
        + nested_check_rels
    )
    non_ascii_capture_mismatch = (
        'macro_rules! make { ($caf\u00e9:ident) => { fn $cafe\u0301() {} }; }\n'
        'make!(check_rels);\n'
        '#[cfg(any())]\n'
        + nested_check_rels
    )
    kelvin_macro_pair = (
        'macro_rules! K { ($n:ident) => { fn other() {} }; }\n'
        'macro_rules! \u212a { ($n:ident) => { fn $n() {} }; }\n'
        'K!(check_rels);\n'
        '#[cfg(any())]\n'
        + nested_check_rels
    )
    kelvin_capture = (
        'macro_rules! make { ($\u212a:ident) => { fn $K() {} }; }\n'
        'make!(check_rels);\n'
        '#[cfg(any())]\n'
        + nested_check_rels
    )
    binary_tree_budget = (
        'macro_rules! m0 { () => { const _: () = (); }; }\n'
        + ''.join(
            f'macro_rules! m{lvl} {{ () => {{ m{lvl - 1}!(); m{lvl - 1}!(); }}; }}\n'
            for lvl in range(1, 17)
        )
        + 'm16!();\n'
        + nested_check_rels
    )

    for label, bad, expected_error in (
        ('continued-string reproducer', continued_string, 'replacement needle not found'),
        ('CRLF continued-string reproducer', continued_string_crlf, 'replacement needle not found'),
        ('fake fn inside continued string', fake_fn_in_continued_string, 'top-level function'),
        ('fake fn inside continued string with real fn', fake_fn_with_real_fn, 'replacement needle not found'),
        ('needle only inside braced return-type macro', macro_sig_only, 'replacement needle not found'),
        ('needle only inside braced where-clause macro', macro_where_only, 'replacement needle not found'),
        ('never-type return with U+200E before !', never_lrm_redirect, 'replacement needle not found'),
        ('never-type return with U+200F before !', never_rlm_redirect, 'replacement needle not found'),
        ('never-type *const with U+2028 before const', never_ls_const_redirect, 'replacement needle not found'),
        ('never-type return with U+0085 before !', never_nel_redirect, 'replacement needle not found'),
        ('never-type *mut with U+2029 before mut', never_ps_mut_redirect, 'replacement needle not found'),
        ('needle only inside braced return-type macro with U+200E', macro_sig_only_lrm, 'replacement needle not found'),
        ('needle only inside braced return-type macro with U+200F', macro_sig_only_rlm, 'replacement needle not found'),
        ('absent function', absent_fn, 'top-level function'),
        ('needle absent in body but present elsewhere', absent_in_body, 'replacement needle not found'),
        ('shebang LF with nested wrapper and empty top-level', shebang_lf_empty, 'replacement needle not found'),
        ('shebang CRLF with nested wrapper and empty top-level', shebang_crlf_empty, 'replacement needle not found'),
        ('inner attribute not shebang with nested wrapper and empty top-level', inner_attr_not_shebang_empty, 'replacement needle not found'),
        ('plain plus r# twin top-level definitions', raw_ident_dup, 'multiple top-level definitions'),
        ('literal suffix 1r before other', lit_suffix_1r, 'replacement needle not found'),
        ('literal suffix 1br before other', lit_suffix_1br, 'replacement needle not found'),
        ('hex literal suffix 0x1br before other', lit_suffix_hex_1br, 'replacement needle not found'),
        ('duplicate UTF-8 BOM', double_bom, 'duplicate UTF-8 BOM'),
        ('multi-byte char escape adjacent to quote', multibyte_char_escape, 'replacement needle not found'),
        ('macro-expanded plus cfg(any()) duplicate', macro_dup, 'multiple top-level definitions'),
        ('sole macro-expanded function', macro_sole, 'macro-expanded and has no direct body span'),
        ('two-spelling non-ASCII macro definitions (DELTA2 Blocker 1)', two_spelling_macro, 'macro name identity cannot be verified'),
        ('ASCII cfg(any()) macro shadowing (DELTA2 Major 2)', ascii_macro_shadow, 'macro shadowing is unsupported'),
        ('single non-ASCII macro definition refused before invocation matching', non_ascii_macro_invoke_mismatch, 'macro name identity cannot be verified'),
        ('single non-ASCII macro definition refused before invocation matching via wrapper', non_ascii_macro_wrapped_mismatch, 'macro name identity cannot be verified'),
        ('non-ASCII capture NFC/NFD mismatch in template', non_ascii_capture_mismatch, 'macro capture name identity cannot be verified'),
        ('Kelvin-sign macro definition pair (CONFIRM3 Blocker 1)', kelvin_macro_pair, 'macro name identity cannot be verified'),
        ('Kelvin-sign capture name (CONFIRM3 Blocker 1)', kelvin_capture, 'macro capture name identity cannot be verified'),
        ('binary-tree macro expansion budget exhaustion (DELTA2 Minor 4)', binary_tree_budget, 'macro expansion budget exceeded'),
    ):
        try:
            r18_missing_unknown(bad)
        except ValueError as error:
            assert expected_error in str(error), f'{label}: unexpected ValueError {str(error)!r}'
        else:
            raise AssertionError(f'replace_in_fn accepted: {label}')

    replacement_target = nested_check_rels.replace(needle, '', 1)
    span_admission_fix1_self_test(nested_check_rels, needle)
    for prefix in (
        discarded,
        'macro_rules! wrap { () => { mod a { fn check_rels(){} } }; }\nwrap!();\n',
    ):
        assert r18_missing_unknown(prefix + nested_check_rels) == prefix + replacement_target
    for prelude, companion, text in (
        (missing_child, 'sub.rs', '#![macro_use]\nmacro_rules! go { () => { fn check_rels() {} }; }'),
        ('mod inner { include!("export.rs"); }\n', 'export.rs', '#[macro_export] macro_rules! exported { () => {}; }'),
    ):
        # Neither file is pinned in the span companion manifest, so even the
        # empty one refuses; admission is by hash, not by content.
        for kind, child in (('empty', ''), ('scope-moving', text)):
            r18 = checked_mutations({f'src/{companion}': child})['R18 missing Unknown'][1]
            try:
                r18(prelude + nested_check_rels)
            except ValueError as error:
                assert 'incomplete' in str(error), str(error)
            else:
                raise AssertionError(f'replace_in_fn accepted unlisted {kind} companion: {companion}')

    macro_sig_and_body_prefix = (
        'macro_rules! ty { ($($t:tt)*) => { bool } }\n'
        'fn check_rels(x: Resolution) -> ty!{\n'
        + needle
        + '} {\n'
        + match_head
    )
    assert r18_missing_unknown(
        macro_sig_and_body_prefix + needle + match_tail
    ) == macro_sig_and_body_prefix + match_tail, (
        'braced return-type macro did not delete only the body arm'
    )
    for ws in ('\u200e', '\u200f'):
        unicode_macro_prefix = macro_sig_and_body_prefix.replace('ty!{', f'ty!{ws}{{')
        assert r18_missing_unknown(
            unicode_macro_prefix + needle + match_tail
        ) == unicode_macro_prefix + match_tail, (
            f'braced return-type macro with U+{ord(ws):04X} did not delete only the body arm'
        )

    macro_where_and_body_prefix = (
        'fn check_rels<T>(x: Resolution) -> bool where ty!{\n'
        + needle
        + '}: Copy {\n'
        + match_head
    )
    assert r18_missing_unknown(
        macro_where_and_body_prefix + needle + match_tail
    ) == macro_where_and_body_prefix + match_tail, (
        'braced where-clause macro did not delete only the body arm'
    )

    many_where_prefix = (
        'fn check_rels<T>(x: Resolution) -> bool where '
        + ', '.join(f'ty!{{ T{i} }}: Copy' for i in range(64))
        + ' {\n'
        + match_head
    )
    assert r18_missing_unknown(
        many_where_prefix + needle + match_tail
    ) == many_where_prefix + match_tail, (
        'many where-clause macros did not delete only the body arm'
    )

    for sig in ('fn check_rels(x: Resolution) -> ! {', 'fn check_rels(x: Resolution) -> *const ! {', "fn check_rels<'a>(x: Resolution) -> &'a ! {"):
        prefix = sig + '\n    let _ = match x {\n'
        suffix = '                Resolution::Absent => true,\n    };\n    loop {}\n}\n'
        assert r18_missing_unknown(prefix + needle + suffix) == prefix + suffix, f'never-type return mishandled: {sig}'

    nested_prefix = (
        'mod a { ' + nested_check_rels + ' }\n'
        'impl Foo { ' + nested_check_rels + ' }\n'
        'fn check_rels(x: Resolution) -> bool {\n'
        + match_head
    )
    assert r18_missing_unknown(
        nested_prefix + needle + match_tail
    ) == nested_prefix + match_tail, 'nested same-name candidates did not target top-level body'

    for label, prefix in (
        ('shebang LF', '#!/bin/sh # }\n' + nested_wrapper + 'fn check_rels(x: Resolution) -> bool {\n' + match_head),
        ('shebang CRLF', '#!/bin/sh # }\r\n' + nested_wrapper + 'fn check_rels(x: Resolution) -> bool {\n' + match_head),
        ('inner attribute not shebang', '#!/* } */\n[allow(unused)]\n' + nested_wrapper + 'fn check_rels(x: Resolution) -> bool {\n' + match_head),
        ('standalone r#check_rels', 'fn r#check_rels(x: Resolution) -> bool {\n' + match_head),
        ('r#fn identifier before check_rels', 'struct r#fn;\nfn check_rels(x: Resolution) -> bool {\n' + match_head),
        ('BOM offset 0 with multibyte UTF-8', '\ufeff// 日本語 — résumé\nfn check_rels(x: Resolution) -> bool {\n    let _ = "café 日本語";\n' + match_head),
        ('BOM + shebang LF with multibyte UTF-8', '\ufeff#!/bin/sh # }\n// 日本語\nfn check_rels(x: Resolution) -> bool {\n    let _ = "café";\n' + match_head),
        ('BOM + shebang CRLF with multibyte UTF-8', '\ufeff#!/bin/sh # }\r\n// 日本語\r\nfn check_rels(x: Resolution) -> bool {\n    let _ = "café";\n' + match_head),
        ('inner body attribute', 'fn check_rels(x: Resolution) -> bool {\n    #![allow(unused)]\n' + match_head),
    ):
        assert r18_missing_unknown(prefix + needle + match_tail) == prefix + match_tail, (
            f'{label}: did not delete exact top-level body arm'
        )

    # Direct replace_in_fn probes: r# prefix stripping, non-ASCII name refusal, empty needle.
    raw_target_src = 'fn check_rels(x: Resolution) -> bool {\n' + match_head + needle + match_tail
    raw_target_expected = 'fn check_rels(x: Resolution) -> bool {\n' + match_head + match_tail
    assert replace_in_fn(raw_target_src, 'r#check_rels', needle, '') == raw_target_expected
    assert replace_in_fn('macro_rules! make { ($n:ident) => { fn $n() { 0 } }; }\nmake!(other);\nfn check_rels() {\n    let a = 1;\n}\n', 'check_rels', 'let a = 1;', 'let a = 2;') == 'macro_rules! make { ($n:ident) => { fn $n() { 0 } }; }\nmake!(other);\nfn check_rels() {\n    let a = 2;\n}\n'
    # Failed dummy probes debit their spent bytes (CONFIRM-FIX6 Major):
    # each unused definition below emits a ~960 KB prefix before its
    # dummy instantiation fails on the unsupported `$crate` token. Eight
    # probes fit the cumulative expanded-size budget, so the edit below
    # proceeds; nine exhaust it (see the error probes) and editing stops.
    def failed_probe_source(count):
        return ''.join(
            'macro_rules! d' + str(i) + ' { ($x:ident) => {const _: &str=stringify!(' + '$x ' * 60000 + '$crate);};}\n'
            for i in range(count)
        ) + 'fn check_rels() {\n    let a = 1;\n}\n'
    assert replace_in_fn(failed_probe_source(8), 'check_rels', 'let a = 1;', 'let a = 2;') == failed_probe_source(8).replace('let a = 1;', 'let a = 2;')
    for label, fn_call, expected_error in (
        ('NFD-spelled function with NFC target', lambda: replace_in_fn('fn cafe\u0301() {\n    let a = 1;\n}\n', 'caf\u00e9', 'let a = 1;', 'let a = 2;'), 'function name identity cannot be verified'),
        ('NFC-spelled function with NFD target', lambda: replace_in_fn('fn caf\u00e9() {\n    let a = 1;\n}\n', 'cafe\u0301', 'let a = 1;', 'let a = 2;'), 'function name identity cannot be verified'),
        ('NFC/NFD top-level duplicate', lambda: replace_in_fn('fn cafe\u0301() { 1 }\nfn caf\u00e9() { 2 }\n', 'caf\u00e9', '1', '3'), 'function name identity cannot be verified'),
        ('NFC/NFD direct plus macro-expanded duplicate', lambda: replace_in_fn('macro_rules! make { ($n:ident) => { fn $n() {} }; }\nmake!(caf\u00e9);\n#[cfg(any())] fn cafe\u0301() { 1 }\n', 'caf\u00e9', '1', '3'), 'function name identity cannot be verified'),
        ('DELTA2 Major 3 U+105C9 / U+105D2+U+0307 pair', lambda: replace_in_fn('#[cfg(any())]\nfn \U000105C9(){let _ = 1;}\nfn \U000105D2\u0307(){}\n', '\U000105C9', '1', '2'), 'function name identity cannot be verified'),
        ('DELTA2 Major 3 U+11383 / U+11382+U+113C9 pair', lambda: replace_in_fn('#[cfg(any())]\nfn \U00011383(){let _ = 1;}\nfn \U00011382\U000113C9(){}\n', '\U00011383', '1', '2'), 'function name identity cannot be verified'),
        ('empty needle', lambda: replace_in_fn('fn check_rels() { 1 }', 'check_rels', '', ''), 'empty replacement needle'),
        ('expanded-size budget on repeated large capture (FredApps #10792)', lambda: replace_in_fn('macro_rules! big { ($s:literal) => { const X: &[&str] = &[' + ', '.join(['$s'] * 64) + ']; }; }\nbig!("' + 'a' * 65536 + '");\nfn check_rels() {\n    let a = 1;\n}\n', 'check_rels', 'let a = 1;', 'let a = 2;'), 'macro expansion budget exceeded'),
        ('failed dummy probes exhaust the cumulative budget (CONFIRM-FIX6 Major)', lambda: replace_in_fn(failed_probe_source(9), 'check_rels', 'let a = 1;', 'let a = 2;'), 'macro expansion budget exceeded'),
    ):
        try:
            fn_call()
        except ValueError as error:
            assert expected_error in str(error), f'{label}: unexpected ValueError {str(error)!r}'
        else:
            raise AssertionError(f'replace_in_fn accepted: {label}')


def case_pool(rows, mutations, controls, jobs, timings):
    # Fresh interpreters own their recognizer pipes and content-addressed caches.
    # Files prevent blocked children; stdin carries only the parent's verified rows.
    cases=shard_cases(mutations, controls)
    with ExitStack() as stack:
        children=[]
        try:
            for index in range(jobs):
                stdin=stack.enter_context(tempfile.TemporaryFile(mode='w+t'))
                json.dump(rows, stdin); stdin.seek(0)
                stdout=stack.enter_context(tempfile.TemporaryFile(mode='w+t'))
                stderr=stack.enter_context(tempfile.TemporaryFile(mode='w+t'))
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


def self_test(sources, rows, jobs=1, timings=False):
    artifact_self_test()
    mutations=checked_mutations(span_sources)
    replace_in_fn_self_test(checked_mutations())
    span_manifest_self_test(sources['lib.rs'], span_sources, Path(__file__).resolve().parents[1])
    controls=checked_controls(sources)
    if jobs == 1:
        results={label: reject_mutation(sources, label, case) for label, case in mutations.items()}
        inventory_check(results, MUTATION_INVENTORY, 'serial mutation')
        check_controls(controls, rows)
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

    assert declarations(sources)==rows, 'mutation audit contaminated the original sources'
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
    sources, span_sources=read_sources(root)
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
                item=reject_mutation(sources, label, mutations[label])
                item['kind']='mutation'
            else:
                accept_control(label, controls[label], rows)
                item=dict(kind='positive', label=label, message='accepted')
            print(json.dumps(item))
        if args.timings: print(f'shard {index}/{count} wall: {time.perf_counter()-start:.3f}s', file=sys.stderr)
        return
    print(f'observation gate: cores={os.cpu_count() or 1} jobs={args.jobs}', file=sys.stderr)
    rows=declarations(sources)
    values=outputs(rows)
    files=[root/'observation-contracts.md',root/'src/contracts_generated.rs']
    # Verify currency before spending time on mutations, even on the default test path.
    for path,value in zip(files,values):
        if args.check or args.self_test:
            verify_output(path.name, path.read_text() if path.exists() else '', value)
        else: path.write_text(value)
    if args.self_test: self_test(sources, rows, args.jobs, args.timings)
    print(f'{len(rows)} declared bounded consumers; register and access audit passed')
    if args.timings:
        print(f'gate wall: {time.perf_counter()-start:.3f}s; units: {unit_audit.cache_info()}', file=sys.stderr)


if __name__=='__main__':
    try: main()
    except (ValueError,AssertionError,OSError,subprocess.SubprocessError) as error:
        print(error,file=sys.stderr);sys.exit(1)
