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


def recognize(sources):
    """Parse every audited token; an unsupported body or grammar node is an error.

    The helper is a standalone, locked build-time tool, never a validator dependency.
    It stays alive for in-memory self-tests so every mutation uses the real parser.
    """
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
    _RECOGNIZER.stdin.write(json.dumps(sources) + '\n')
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
        # Positive indices for custom XML store consumption and relationship use; the unused
        # store verdict still requires CompleteSet::missing on the complete exclusion collection.
        ('lib.rs', 'resolve_item_identity', 'evidence.ids'),
        ('lib.rs', 'resolve_item_identity', 'bindings'),
        ('lib.rs', 'collect_incoming_store_sources', 'indexed_stories'),
        ('lib.rs', 'bound_item', 'self.bound'),
        ('lib.rs', 'props_target_matched', 'targets'),
        ('lib.rs', 'identity_unestablished', 'self.identity_unestablished'),
        ('lib.rs', 'usage_capped', 'self.items'),
        ('lib.rs', 'usage_capped', 'self.source_usage_capped'),
        ('lib.rs', 'unused_item', 'self.items'),
        ('lib.rs', 'classify', 'self.established_roles'),
        ('scan.rs', 'uses', 'self.rel_ids'),
        ('scan.rs', 'observe', 'self.rel_ids'),
        ('scan.rs', 'rescan_rel_ids_prefix', 'type_ids'),
        ('scan.rs', 'rescan_rel_ids_prefix', 'empty_only_ids'),
        ('scan.rs', 'observe_binding', 'self.binding_ids'),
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
    for receiver, positive_allowed in semantic.get('membership_calls', []):
        if (name,func,receiver) in structural_membership:
            continue
        if decl and positive_allowed:
            continue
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
      'R18 missing Unknown': ('lib.rs', lambda s: s.replace('                Resolution::Unknown(_) => false,\n', '', 1)),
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
    # A legitimate positive membership call on one receiver must not authorize a negated call on
    # the same receiver, including parenthesized receivers and turbofish method type arguments.
    mutations['mixed positive and negated membership on same receiver'] = (
        'lib.rs',
        lambda s: s + '\nfn mixed_polarity_probe(pkg: &Package, a: &PartId, b: &PartId) -> usize { observation_contract! { rules: "-"; collections: "-"; scope: "mixed polarity test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); usize::from(reached.contains(a) && !reached.contains(b)) }\n',
    )
    mutations['parenthesized negated membership alongside positive use'] = (
        'lib.rs',
        lambda s: s + '\nfn paren_polarity_probe(pkg: &Package, a: &PartId, b: &PartId) -> usize { observation_contract! { rules: "-"; collections: "-"; scope: "paren polarity test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); usize::from(reached.contains(a) && !(reached).contains(b)) }\n',
    )
    mutations['turbofish negated membership alongside positive use'] = (
        'lib.rs',
        lambda s: s + '\nfn turbofish_polarity_probe(pkg: &Package, a: &PartId, b: &PartId) -> usize { observation_contract! { rules: "-"; collections: "-"; scope: "turbofish polarity test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); usize::from(reached.contains(a) && !reached.contains::<PartId>(b)) }\n',
    )
    mutations['statement debug_assert negated membership alongside positive use'] = (
        'lib.rs',
        lambda s: s + '\nfn stmt_assert_polarity_probe(pkg: &Package, a: &PartId, b: &PartId) -> usize { observation_contract! { rules: "-"; collections: "-"; scope: "stmt debug_assert polarity test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); debug_assert!(!reached.contains(b)); usize::from(reached.contains(a)) }\n',
    )
    mutations['statement matches guard negated membership alongside positive use'] = (
        'lib.rs',
        lambda s: s + '\nfn stmt_matches_polarity_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "stmt matches polarity test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { matches!(x, _ if { return !reached.contains(x) }); false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['boolean comparison negated membership alongside positive use'] = (
        'lib.rs',
        lambda s: s + '\nfn cmp_false_polarity_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "cmp false polarity test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.contains(x) == false; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['local boolean alias negated membership alongside positive use'] = (
        'lib.rs',
        lambda s: s + '\nfn local_not_polarity_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "local not polarity test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let found = reached.contains(x); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['matches true wrapper negated membership in closure'] = (
        'lib.rs',
        lambda s: s + '\nfn matches_true_not_polarity_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "matches true not polarity test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let found = matches!(reached.contains(x), true); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['eq true wrapper negated membership in closure'] = (
        'lib.rs',
        lambda s: s + '\nfn eq_true_not_polarity_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "eq true not polarity test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let found = reached.contains(x) == true; !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter any negated inside closure of tuple function'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_iter_any_absence_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure iter any absence test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| !reached.iter().any(|r| r == x); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter all inside closure of tuple function'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_iter_all_absence_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure iter all absence test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().all(|r| r != x); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw get is_none inside closure of tuple function'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_get_is_none_absence_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure get is_none absence test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.get(x).is_none(); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['matches guard wrapper negated membership in closure'] = (
        'lib.rs',
        lambda s: s + '\nfn matches_guard_not_polarity_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "matches guard not polarity test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let found = matches!(x, y if reached.contains(y)); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['guarded match wrapper negated membership in closure'] = (
        'lib.rs',
        lambda s: s + '\nfn guarded_match_not_polarity_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "guarded match not polarity test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let found = match x { y if reached.contains(y) => true, _ => false }; !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw get is_some_and negated inside closure of tuple function'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_get_is_some_and_absence_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure get is_some_and absence test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| !reached.get(x).is_some_and(|r| r == x); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter any inverted match inside closure of tuple function'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_match_iter_any_absence_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure match iter any absence test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| match reached.iter().any(|r| r == x) { true => false, false => true }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw get None true match inside closure of tuple function'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_match_get_none_absence_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure match get none absence test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| match reached.get(x) { Some(_) => false, None => true }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw get inverted if let inside closure of tuple function'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_if_let_get_absence_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure if let get absence test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| if let Some(_) = reached.get(x) { false } else { true }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['match pattern guard if let negated membership in closure'] = (
        'lib.rs',
        lambda s: s + '\nfn match_pattern_guard_if_let_absence_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "match pattern guard if let absence test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let found = match x { y if let Some(_) = reached.get(y) => true, _ => false }; !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw get early return false if let inside closure of tuple function'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_if_let_early_return_absence_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure if let early return absence test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { if let Some(_) = reached.get(x) { return false; } true }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw get let else return true inside closure of tuple function'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_let_else_absence_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure let else absence test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let Some(_) = reached.get(x) else { return true }; false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['associated Option is_none on raw get inside closure of tuple function'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_option_is_none_call_absence_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure Option::is_none absence test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| Option::is_none(&reached.get(x)); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter position is_none_or inside closure of tuple function'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_iter_position_is_none_or_absence_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure iter position is_none_or absence test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().position(|r| r == x).is_none_or(|_| false); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['match arm conditional assign absent false inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_match_assign_absent_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure match assign absent test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut absent = true; match reached.get(x) { Some(_) => { absent = false; true }, _ => false }; absent }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['match pattern guard assign found true negated inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_match_guard_assign_found_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure match guard assign found test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; match x { y if let Some(_) = reached.get(y) => { found = true; true }, _ => false }; !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['for loop over raw get early return false inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_for_get_early_return_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure for get early return test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { for _ in reached.get(x) { return false; } true }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['parenthesized Option is_none on raw get inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_paren_option_is_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure paren Option::is_none test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| (Option::is_none)(&reached.get(x)); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['aliased Option is_none binding on raw get inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_aliased_option_is_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure aliased Option::is_none test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let miss = Option::is_none; miss(&reached.get(x)) }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter filter next is_none_or inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_iter_filter_next_is_none_or_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure iter filter next is_none_or test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().filter(|r| *r == x).next().is_none_or(|_| false); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['negated raw get map_or false inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_neg_map_or_false_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure neg map_or false test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| !reached.get(x).map_or(false, |_| true); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['negated raw get map unwrap_or false inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_neg_unwrap_or_false_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure neg unwrap_or false test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| !reached.get(x).map(|_| true).unwrap_or(false); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['for loop over aliased raw iter filter inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_for_aliased_filter_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure for aliased filter test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let hits = reached.iter().filter(|r| *r == x); for _ in hits { return false; } true }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['labeled break false inside for loop over raw get'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_labeled_break_for_get_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure labeled break for get test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| \'search: { for _ in reached.get(x) { break \'search false; } true }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['match guard side-effect assign absent false inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_match_guard_side_effect_assign_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure match guard side-effect assign test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut absent = true; match reached.get(x) { Some(_) if { absent = false; true } => true, _ => false }; absent }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['negated positive match over raw get inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_negated_match_get_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure negated match get test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| !match reached.get(x) { Some(_) => true, _ => false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['tuple-bound Option is_none on raw get inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_tuple_option_is_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure tuple Option::is_none test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let miss = (Option::is_none,); (miss.0)(&reached.get(x)) }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter filter nth_back is_none_or inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_iter_filter_nth_back_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure iter filter nth_back test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().filter(|r| *r == x).nth_back(0).is_none_or(|_| false); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter filter count eq zero inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_iter_filter_count_zero_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure iter filter count zero test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().filter(|r| *r == x).count() == 0; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['std ops Not on raw get map_or inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_std_not_map_or_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure std::ops::Not map_or test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| std::ops::Not::not(reached.get(x).map_or(false, |_| true)); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw get map or Some true unwrap inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_get_map_or_some_true_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure get map or Some true test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.get(x).map(|_| false).or(Some(true)).unwrap(); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['method Not::not on raw get is_some inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_method_not_is_some_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure method .not() test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { use std::ops::Not; reached.get(x).is_some().not() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter filter count method eq zero inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_filter_count_eq_method_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure filter count.eq(&0) test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().filter(|r| *r == x).count().eq(&0); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter filter count eq aliased zero inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_filter_count_aliased_zero_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure filter count == zero test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let zero = 0; reached.iter().filter(|r| *r == x).count() == zero }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['negated local bool from filtered count gt zero inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_neg_local_filter_count_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure !found from filter count > 0 test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let found = reached.iter().filter(|r| *r == x).count() > 0; !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter filter peekable peek is_none_or inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_filter_peek_is_none_or_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure peek().is_none_or() test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().filter(|r| *r == x).peekable().peek().is_none_or(|_| false); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw get as_slice is_empty inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_get_as_slice_is_empty_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure get().as_slice().is_empty() test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.get(x).as_slice().is_empty(); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['inline for loop over raw iter returning false inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_inline_for_iter_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure inline for loop test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { for r in reached.iter() { if r == x { return false; } } true }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['for_each over raw get into_iter setting found true then negated'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_for_each_found_neg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure for_each found = true !found test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; reached.get(x).into_iter().for_each(|_| found = true); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['immediately invoked closure setting absent false inside raw if'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_iife_absent_false_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure IIFE absent = false test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut absent = true; if reached.get(x).is_some() { (|| absent = false)(); } absent }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['clone_from false inside raw if let Some'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_clone_from_false_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure clone_from(&false) test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut missing = true; if let Some(_) = reached.get(x) { missing.clone_from(&false); } missing }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['local closure taking raw get and calling is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_param_raw_get_is_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure param raw get is_none test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let miss = |v: Option<&PartId>| v.is_none(); miss(reached.get(x)) }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['local closure returning raw get then is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_return_raw_get_is_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure return raw get is_none test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let lookup = |y: &PartId| reached.get(y); lookup(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['method eq(&None) on raw get inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_get_eq_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure get().eq(&None) test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.get(x).eq(&None); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['reversed false.eq(&raw contains) inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_false_eq_contains_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure false.eq(&contains) test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| false.eq(&reached.contains(x)); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['reversed 0.eq(&filtered count) inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_zero_eq_filtered_count_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure 0.eq(&filtered count) test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| 0usize.eq(&reached.iter().filter(|r| *r == x).count()); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['local closure explicit return raw get then is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_explicit_return_get_is_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure explicit return get is_none test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let lookup = |y: &PartId| { return reached.get(y); }; lookup(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['local closure returning filtered count then eq zero'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_return_filtered_count_zero_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure return filtered count == 0 test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let hits = || reached.iter().filter(|r| *r == x).count(); hits() == 0 }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['local closure returning raw contains then eq(&false)'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_return_contains_eq_false_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure return contains eq(&false) test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let hit = || reached.contains(x); hit().eq(&false) }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['unconditional for loop &= accumulator over raw iter'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_for_bitand_assign_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure for &= accumulator test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut absent = true; for r in reached.iter() { absent &= r != x; } absent }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['unconditional for loop |= accumulator negated over raw iter'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_for_bitor_assign_neg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure for |= !found test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; for r in reached.iter() { found |= r == x; } !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['unconditional for_each |= accumulator negated over raw iter'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_for_each_bitor_assign_neg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure for_each |= !found test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; reached.iter().for_each(|r| found |= r == x); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['positive fold(false) over raw iter then negated'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_fold_false_neg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure fold(false) !found test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let found = reached.iter().fold(false, |acc, r| acc || r == x); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['aliased closure passed to get().into_iter().for_each'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_aliased_for_each_mark_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure aliased for_each(mark) test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mark = |_: &PartId| found = true; reached.get(x).into_iter().for_each(mark); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw get().map(|_| found = true) then negated'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_get_map_assign_neg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure get().map(found=true) !found test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; reached.get(x).map(|_| found = true); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['Cell::set(false) inside raw if get().is_some()'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_cell_set_false_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure Cell::set(false) test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let missing = std::cell::Cell::new(true); if reached.get(x).is_some() { missing.set(false); } missing.get() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter map for_each conditional absent false inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_iter_map_for_each_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure iter().map().for_each() test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut absent = true; reached.iter().map(|r| r == x).for_each(|hit| { if hit { absent = false; } }); absent }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['associated Iterator::for_each over raw iter map inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_assoc_iter_map_for_each_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure Iterator::for_each over map test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut absent = true; Iterator::for_each(reached.iter().map(|r| r == x), |hit| { if hit { absent = false; } }); absent }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['for loop over raw iter map |= accumulator negated inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_for_iter_map_bitor_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure for iter().map() |= test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; for hit in reached.iter().map(|r| r == x) { found |= hit; } !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['local closure late assign raw get then is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_late_assign_get_is_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure late assign get is_none test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let lookup = || { let hit; hit = reached.get(x); hit }; lookup().is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['local closure late assign raw contains return then negated'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_late_assign_contains_ret_neg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure late assign contains return !lookup test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let lookup = || { let hit; hit = reached.contains(x); return hit; }; !lookup() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['loop break raw get then is_none inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_loop_break_get_is_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure loop break get is_none test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let hit = loop { break reached.get(x); }; hit.is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['unconditional Cell::set in raw for loop then negated'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_for_cell_set_neg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure for Cell::set test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let found = std::cell::Cell::new(false); for r in reached.iter() { found.set(found.get() || r == x); } !found.get() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['tuple field assign true inside raw if get().is_some()'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_tuple_field_assign_true_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure tuple field state.0 = true test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut state = (false,); if reached.get(x).is_some() { state.0 = true; } !state.0 }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['local mutator mark() invoked inside raw get().map()'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_get_map_call_mark_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure get().map(|_| mark()) test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mut mark = || found = true; reached.get(x).map(|_| mark()); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['local mutator mark() invoked inside raw if get().is_some()'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_if_get_call_mark_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure if get().is_some() mark() test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mut mark = || found = true; if reached.get(x).is_some() { mark(); } !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter map sum eq zero inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_iter_map_sum_zero_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure iter().map().sum() == 0 test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().map(|r| usize::from(r == x)).sum::<usize>() == 0; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['local closure returning local bool set inside raw if then negated'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_return_branch_tainted_bool_neg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure branch-tainted bool return !lookup test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let lookup = || { let mut found = false; if reached.get(x).is_some() { found = true; } found }; !lookup() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['turbofish Iterator::sum eq zero inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_turbofish_sum_zero_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure Iterator::sum::<usize> == 0 test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| Iterator::sum::<usize>(reached.iter().map(|r| usize::from(r == x))) == 0; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['turbofish Iterator::product ne zero inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_turbofish_product_ne_zero_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure Iterator::product::<usize> != 0 test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| Iterator::product::<usize>(reached.iter().map(|r| usize::from(r != x))) != 0; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['turbofish Iterator::for_each |= accumulator inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_turbofish_for_each_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure Iterator::for_each::<_> test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; Iterator::for_each::<_>(reached.iter(), |r| found |= r == x); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter map_while |= accumulator inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_map_while_bitor_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure map_while |= test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; reached.iter().map_while(|r| { found |= r == x; Some(()) }).count(); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['associated Iterator::map_while |= accumulator inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_assoc_map_while_bitor_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure Iterator::map_while |= test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; Iterator::map_while(reached.iter(), |r| { found |= r == x; Some(()) }).count(); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter skip_while |= accumulator inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_skip_while_bitor_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure skip_while |= test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; reached.iter().skip_while(|r| { found |= *r == x; true }).count(); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter flat_map count eq zero inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_flat_map_count_zero_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure flat_map().count() == 0 test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().flat_map(|r| (r == x).then_some(())).count() == 0; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['raw iter map flatten count eq zero inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_map_flatten_count_zero_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure map().flatten().count() == 0 test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().map(|r| (r == x).then_some(())).flatten().count() == 0; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['parenthesized late assign raw get then is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_paren_late_assign_get_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure (hit) = get() test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let hit; (hit) = reached.get(x); hit.is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['tuple field late assign raw get then is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_tuple_late_assign_get_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure state.0 = get() test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut state = (None,); state.0 = reached.get(x); state.0.is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['closure tuple field late assign raw get then is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_inner_tuple_late_assign_get_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure inner state.0 = get() test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let lookup = || { let mut state = (None,); state.0 = reached.get(x); state.0 }; lookup().is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['closure conditional return true on raw get then negated'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_cond_return_true_neg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure conditional return true !lookup test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let lookup = || { if reached.get(x).is_some() { return true; } false }; !lookup() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['loop conditional break true on raw get then negated'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_loop_cond_break_true_neg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure loop break true !hit test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let hit = loop { if reached.get(x).is_some() { break true; } break false; }; !hit }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['short-circuit && assign found true then negated'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_short_circuit_and_assign_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure && { found = true; true } !found test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let _ = reached.contains(x) && { found = true; true }; !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['short-circuit || assign absent true inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_short_circuit_or_assign_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure || { absent = true; true } test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut absent = false; let _ = reached.contains(x) || { absent = true; true }; absent }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['branch-local alias call = mark inside raw if get().is_some()'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_if_local_alias_mark_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure if { let mut call = mark; call(); } test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mut mark = || found = true; if reached.get(x).is_some() { let mut call = mark; call(); } !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['branch-local alias call = mark inside raw get().map()'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_map_local_alias_mark_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure map(|_| { let mut call = mark; call(); }) test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mut mark = || found = true; reached.get(x).map(|_| { let mut call = mark; call(); }); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['computed if-selected mutator inside raw get().map()'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_map_if_selected_mark_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure map(|_| (if true { mark } else { mark })()) test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mut mark = || found = true; reached.get(x).map(|_| (if true { mark } else { mark })()); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['dereferenced accumulator *p = *p || match in raw for loop'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_for_deref_accum_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure for *p = *p || r == x test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let p = &mut found; for r in reached.iter() { *p = *p || r == x; } !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['associated AtomicBool::fetch_or in raw for loop'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_for_atomic_fetch_or_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure for AtomicBool::fetch_or test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let found = std::sync::atomic::AtomicBool::new(false); for r in reached.iter() { std::sync::atomic::AtomicBool::fetch_or(&found, r == x, std::sync::atomic::Ordering::Relaxed); } !found.load(std::sync::atomic::Ordering::Relaxed) }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['HashSet::is_disjoint on raw collection inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_is_disjoint_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure is_disjoint test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| std::collections::HashSet::from([x.clone()]).is_disjoint(reached); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['if let Some(hit) = Some(raw contains) negated inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn closure_if_let_some_wrap_contains_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "closure if let Some(hit) = Some(contains) test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| if let Some(hit) = Some(reached.contains(x)) { !hit } else { false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.3 struct field named decoded assigned raw get then is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_decoded_field_assign_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 decoded field assign test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { struct Tmp<T> { decoded: T } let mut tmp = Tmp { decoded: None }; tmp.decoded = reached.get(x); tmp.decoded.is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.3 non-Entry generic Slot decoded field get is_none'] = (
        'lib.rs',
        lambda s: s + '\nstruct R24Slot<T> { decoded: T }\nfn r24_slot_decoded_probe(cache: &R24Slot<std::collections::BTreeSet<PartId>>, id: &PartId) -> bool { observation_contract! { rules: "-"; collections: "type.BTreeSet*1"; scope: "r24 slot decoded test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } cache.decoded.get(id).is_none() }\n',
    )
    mutations['24.4 mut tuple alias write raw get then is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_mut_tuple_alias_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 mut tuple alias test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut boxv = (None,); let p = &mut boxv; p.0 = reached.get(x); boxv.0.is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.4 mut array alias write raw get then is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_mut_array_alias_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 mut array alias test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut boxv = [None]; let p = &mut boxv; p[0] = reached.get(x); boxv[0].is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.4 Option clone_from raw get then is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_clone_from_get_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 clone_from get test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut hit = None; hit.clone_from(&reached.get(x)); hit.is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.4 Option replace raw get then flatten is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_replace_get_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 replace get test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut hit = None; hit.replace(reached.get(x)); hit.flatten().is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.5 block-local callee inner mark in raw if'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_block_local_callee_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 block local callee test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mark = || found = true; if reached.get(x).is_some() { let mut call = { let inner = mark; inner }; call(); } !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.5 if let Some mut call wrapped mark in raw if'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_if_let_wrapped_callee_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 if let wrapped callee test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mark = || found = true; if reached.get(x).is_some() { if let Some(mut call) = Some(mark) { call(); } } !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.5 identity wrapped mark in raw get map'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_identity_callee_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 identity callee test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mark = || found = true; reached.get(x).map(|_| { let mut call = std::convert::identity(mark); call(); }); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.5 Some unwrap mark in raw get map'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_some_unwrap_callee_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 some unwrap callee test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mark = || found = true; reached.get(x).map(|_| { let mut call = Some(mark).unwrap(); call(); }); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.6 short-circuit and return true in closure if cond'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_sc_return_true_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 short circuit return true test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let lookup = || { if reached.contains(x) && { return true; } {} false }; !lookup() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.6 short-circuit and break true in loop if cond'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_sc_break_true_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 short circuit break true test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let hit = loop { if reached.contains(x) && { break true; } {} break false; }; !hit }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.6 let else return false then negated closure'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_let_else_closure_neg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 let else closure neg test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let lookup = || { let Some(_) = reached.get(x) else { return false; }; true }; !lookup() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.6 try operator raw get in closure then is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_try_get_closure_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 try get closure test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let lookup = || -> Option<()> { reached.get(x)?; Some(()) }; lookup().is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.7 repeat array raw get then is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_repeat_get_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 repeat get test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let arr = [reached.get(x); 1]; arr[0].is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.7 vec macro raw get then is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_vec_get_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 vec get test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let arr = vec![reached.get(x)]; arr[0].is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.7 if let iter next payload negated via bind_cond_lets'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_if_let_iter_next_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 if let iter next test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| if let Some(hit) = [reached.contains(x)].into_iter().next() { !hit } else { false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.7 while let iter next payload negated via bind_cond_lets'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_while_let_iter_next_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 while let iter next test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut it = [reached.contains(x)].into_iter(); while let Some(hit) = it.next() { if !hit { return true; } } false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.7 match iter next payload is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_match_iter_next_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 match iter next test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| match [reached.get(x)].into_iter().next() { Some(hit) => hit.is_none(), None => false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.7 for loop over array raw contains early return on negated'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_for_array_contains_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 for array contains test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { for hit in [reached.contains(x)] { if !hit { return true; } } false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.8 BTreeSet range count eq zero'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_range_count_zero_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 range count zero test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.range(x..=x).count() == 0; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.8 set intersection operator is_empty'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_set_bitand_op_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "type.BTreeSet*1"; scope: "r24 set bitand op test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut s = std::collections::BTreeSet::new(); s.insert(x.clone()); (&s & &reached).is_empty() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.8 destructive clone remove negated'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_clone_remove_neg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 clone remove neg test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut c = reached.clone(); !c.remove(x) }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.8 destructive clone retain is_empty'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_clone_retain_empty_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 clone retain empty test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut c = reached.clone(); c.retain(|y| y == x); c.is_empty() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.9 Peekable next_if method callback mutation'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_peekable_next_if_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 peekable next_if test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut it = reached.iter().peekable(); let mut found = false; while it.next_if(|y| { found |= *y == x; true }).is_some() {} !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.9 associated Peekable next_if callback mutation'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_assoc_peekable_next_if_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 assoc peekable next_if test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut it = reached.iter().peekable(); let mut found = false; while std::iter::Peekable::next_if(&mut it, |y| { found |= *y == x; true }).is_some() {} !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.10 once find_map raw get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_once_find_map_get_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 once find_map get test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| std::iter::once(x).find_map(|y| reached.get(y)).is_none(); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.10 Some map raw contains if let negated'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_some_map_contains_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 some map contains test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| if let Some(hit) = Some(x).map(|y| reached.contains(y)) { !hit } else { false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.10 from_fn around filtered raw iter count zero'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_from_fn_filtered_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 from_fn filtered test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut it = reached.iter().filter(|y| *y == x); std::iter::from_fn(|| it.next()).count() == 0 }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['24.10 raw iter map collect Option is_some'] = (
        'lib.rs',
        lambda s: s + '\nfn r24_collect_option_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r24 collect option test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().map(|y| if y == x { None } else { Some(()) }).collect::<Option<()>>().is_some(); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.3 shadowed local struct Entry decoded field get is_none'] = (
        'lib.rs',
        lambda s: s + '\ntype R25Reach = std::collections::BTreeSet<PartId>;\nfn r25_shadowed_entry_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 shadowed entry test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { struct Entry<T = R25Reach> { decoded: T } let e = Entry { decoded: reached.clone() }; let q = |s: &Entry| s.decoded.get(x).is_none(); q(&e) }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.4 Option replace raw collection then unwrap get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_replace_raw_coll_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 replace raw coll test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut boxv = None; boxv.replace(&reached); boxv.unwrap().get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.4 mut tuple alias write Some raw collection then get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_tuple_alias_raw_coll_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 tuple alias raw coll test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut boxv = (None,); let p = &mut boxv; p.0 = Some(&reached); boxv.0.unwrap().get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.4 Vec push raw collection then get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_vec_push_raw_coll_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "type.Vec*1"; scope: "r25 vec push raw coll test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut v = Vec::new(); v.push(&reached); v[0].get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.4 untyped local closure taking raw collection'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_untyped_local_closure_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 untyped local closure raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let h = |s: &_| s.get(x).is_none(); h(&reached) }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.5 array raw get into_iter any closure is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_array_any_is_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 array any is_none test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [reached.get(x)].into_iter().any(|v| v.is_none()); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.5 array raw contains next is_some_and negated'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_next_is_some_and_neg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 next is_some_and neg test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [reached.contains(x)].into_iter().next().is_some_and(|v| !v); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.5 Some raw collection is_some_and get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_some_raw_is_some_and_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 some raw is_some_and test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| Some(&reached).is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.5 array raw get iter any Option::is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_array_any_fn_is_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 array any fn is_none test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [reached.get(x)].iter().any(Option::is_none); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.6 once_with mark inside raw if'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_once_with_mark_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 once_with mark test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mark = || found = true; if reached.contains(x) { std::iter::once_with(mark).next(); } !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.6 None unwrap_or_else mark inside raw if'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_unwrap_or_else_mark_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 unwrap_or_else mark test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mark = || found = true; if reached.contains(x) { None::<()>.unwrap_or_else(mark); } !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.6 true then mark inside raw if'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_true_then_mark_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 true then mark test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mark = || found = true; if reached.contains(x) { true.then(mark); } !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.7 raw get try operator then found true ignored return'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_try_continuation_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 try continuation test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mut lookup = || { reached.get(x)?; found = true; Some(()) }; let _ = lookup(); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.7 nested if try operator then found true ignored return'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_nested_if_try_continuation_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 nested if try continuation test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mut lookup = || -> Option<()> { if true { reached.get(x)?; } found = true; Some(()) }; let _ = lookup(); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.7 for loop if raw contains continue else return true'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_if_continue_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 if continue test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { for _ in [()] { if reached.contains(x) { continue; } return true; } false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.7 labeled block if raw contains valueless break else return true'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_if_valueless_break_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 if valueless break test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { \'b: { if reached.contains(x) { break \'b; } return true; } false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.8 matches array raw get next Some None'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_matches_some_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 matches some none test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| matches!([reached.get(x)].into_iter().next(), Some(None)); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.8 if let Some false array raw contains next'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_if_let_some_false_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 if let some false test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| if let Some(false) = [reached.contains(x)].into_iter().next() { true } else { false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.8 let zero range count else return false'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_let_zero_range_count_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 let zero range count test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let 0 = reached.range(x..=x).count() else { return false; }; true }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.9 slice get 0 on array raw contains negated'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_slice_get_zero_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 slice get zero test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let arr = [reached.contains(x)]; if let Some(v) = arr.get(0) { !*v } else { false } }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.10 cloned set insert direct absence'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_clone_insert_absence_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 clone insert absence test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut s = reached.clone(); s.insert(x.clone()) }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.10 cloned set replace eq None'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_clone_replace_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 clone replace none test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut s = reached.clone(); s.replace(x.clone()) == None }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.10 cloned set remove then len eq prev'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_clone_remove_len_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 clone remove len test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut s = reached.clone(); let n = s.len(); s.remove(x); s.len() == n }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.10 set union count gt raw len'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_union_count_gt_len_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 union count gt len test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.union(&[x.clone()].into_iter().collect()).count() > reached.len(); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.11 for loop over cloned raw set early return false'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_for_clone_set_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 for clone set test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { for y in reached.clone() { if &y == x { return false; } } true }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.12 range bound raw get then start is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_range_bound_get_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 range bound get test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let rng = reached.get(x)..None; rng.start.is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.12 vec repeat filtered count then is_empty'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_vec_repeat_count_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 vec repeat count test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let n = reached.range(x..=x).count(); let v = vec![(); n]; v.is_empty() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['25.12 range 0..filtered_count next is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r25_range_count_next_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r25 range count next test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let n = reached.range(x..=x).count(); (0..n).next().is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.2 package nested struct Entry fn decoded get is_none'] = (
        'package.rs',
        lambda s: s + '\ntype R26Reach = std::collections::BTreeSet<crate::PartId>;\npub(crate) fn r26_nested_entry_probe(r: &R26Reach, id: &crate::PartId) -> bool { observation_contract! { rules: "-"; collections: "-"; scope: "r26 nested entry test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } struct Entry<T = R26Reach> { decoded: T } fn q(e: &Entry, id: &crate::PartId) -> bool { e.decoded.get(id).is_none() } q(&Entry { decoded: r.clone() }, id) }\n',
    )
    mutations['26.3 slice fill Some raw collection then get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_slice_fill_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 slice fill test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut arr = [None]; arr.fill(Some(&reached)); arr[0].unwrap().get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.3 Vec extend_from_slice raw collection then get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_extend_from_slice_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 extend_from_slice test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut arr = vec![]; arr.extend_from_slice(&[&reached]); arr[0].get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.3 slice copy_from_slice raw collection then get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_copy_from_slice_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 copy_from_slice test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut arr = [None]; arr.copy_from_slice(&[Some(&reached)]); arr[0].unwrap().get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.3 OnceCell get_or_init raw collection then get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_once_cell_init_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 once cell test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let cell = std::cell::OnceCell::new(); let _ = cell.get_or_init(|| &reached); cell.get().unwrap().get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.4 Some map returning raw collection then is_some_and is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_some_map_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 some map raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| Some(()).map(|_| &reached).is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.4 true then_some raw collection then unwrap get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_then_some_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 then_some raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| true.then_some(&reached).unwrap().get(x).is_none(); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.4 once_with returning raw collection then any is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_once_with_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 once_with raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| std::iter::once_with(|| &reached).any(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.4 filter_map returning Some raw collection then any is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_filter_map_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 filter_map raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [()].into_iter().filter_map(|_| Some(&reached)).any(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.5 for m in mark array true then m inside raw if'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_for_mark_then_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 for mark then test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mark = || found = true; if reached.contains(x) { for m in [mark] { true.then(m); } } !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.5 for m in mark array once_with m next inside raw if'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_for_mark_once_with_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 for mark once_with test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mark = || found = true; if reached.contains(x) { for m in [mark] { std::iter::once_with(m).next(); } } !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.6 block-scoped q try followed by found true'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_block_try_escape_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 block try escape test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mut h = || { { let q = reached.get(x); q?; } found = true; Some(()) }; let _ = h(); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.6 tuple same-statement try and found true'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_tuple_try_escape_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 tuple try escape test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mut h = || { let _ = (reached.get(x)?, found = true); Some(()) }; let _ = h(); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.6 macro vec try followed by found true'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_macro_vec_try_escape_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 macro vec try escape test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut found = false; let mut h = || { let _ = vec![reached.get(x)?]; found = true; Some(()) }; let _ = h(); !found }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.7 lowercase const absent in matches Some absent'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_lowercase_const_pat_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 lowercase const pat test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { const absent: bool = false; matches!([reached.contains(x)].into_iter().next(), Some(absent)) }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.8 array raw get contains None'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_slice_contains_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 slice contains None test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [reached.get(x)].contains(&None); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.8 array raw contains contains false'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_slice_contains_false_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 slice contains false test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [reached.contains(x)].contains(&false); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.8 array raw get starts_with None'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_slice_starts_with_none_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 slice starts_with None test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [reached.get(x)].starts_with(&[None]); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.8 BTreeMap from raw contains get false is_some'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_btreemap_get_false_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 btreemap get false test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| std::collections::BTreeMap::from([(reached.contains(x), ())]).get(&false).is_some(); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.8 HashSet from raw contains is_superset false'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_hashset_superset_false_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 hashset superset false test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| HashSet::from([reached.contains(x)]).is_superset(&HashSet::from([false])); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.9 double negation insert absence'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_double_not_insert_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 double not insert test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut s = reached.clone(); !!s.insert(x.clone()) }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.9 negated insert eq false absence'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_not_insert_eq_false_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 not insert eq false test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut s = reached.clone(); !s.insert(x.clone()) == false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.10 cloned set insert then ne original'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_mutated_set_ne_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 mutated set ne test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut s = reached.clone(); s.insert(x.clone()); s != reached }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.10 cloned set remove then original is_subset'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_mutated_set_is_subset_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 mutated set is_subset test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut s = reached.clone(); s.remove(x); reached.is_subset(&s) }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.10 cloned set remove then iter size_hint eq prev'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_mutated_set_size_hint_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 mutated set size_hint test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut s = reached.clone(); let n = s.len(); s.remove(x); s.iter().size_hint().0 == n }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.10 inverted filtered count arithmetic 1 - n eq 1'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_inverted_count_arith_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 inverted count arith test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let n = reached.range(x..=x).count(); 1 - n == 1 }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.10 mutated set len saturating_sub prev gt 0'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_len_saturating_sub_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 len saturating_sub test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut s = reached.clone(); let n = s.len(); s.insert(x.clone()); s.len().saturating_sub(n) > 0 }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.11 array indexed by filtered range count'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_index_filtered_count_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 index filtered count test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let n = reached.range(x..=x).count(); [true, false][n] }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['26.11 array indexed by raw contains as usize'] = (
        'lib.rs',
        lambda s: s + '\nfn r26_index_contains_usize_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r26 index contains usize test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let n = reached.contains(x) as usize; [true, false][n] }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.1 uppercase local _1 set intersection is_empty'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_uppercase_local_bitand_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 uppercase local bitand test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let _1: std::collections::BTreeSet<PartId> = [x.clone()].into_iter().collect(); (&reached & &_1).is_empty() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.2 std::iter::zip raw slice any get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_zip_raw_any_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 zip raw any test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| std::iter::zip([&reached], [()]).any(|(s, _)| s.get(x).is_none()); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.2 std::convert::identity Some raw is_some_and get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_identity_some_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 identity some raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| std::convert::identity(Some(&reached)).is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.3 inferred return type closure -> _ get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_inferred_ret_closure_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 inferred ret closure test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| -> _ { reached.get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.3 array-returning helper fn probe -> [bool; 1]'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_array_bool_return_probe(pkg: &Package, x: &PartId) -> [bool; 1] { observation_contract! { rules: "-"; collections: "-"; scope: "r27 array bool return test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); [reached.get(x).is_none()] }\n',
    )
    mutations['27.4 range chain count eq 1'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_range_chain_count_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 range chain count test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.range(x..=x).chain([x]).count() == 1; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.4 array range next flatten count eq 1'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_array_flatten_count_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 array flatten count test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [reached.range(x..=x).next(), Some(x)].into_iter().flatten().count() == 1; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.5 mutated set iter nth is_some'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_mutated_set_nth_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 mutated set nth test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let n = reached.len(); let mut s = reached.clone(); s.insert(x.clone()); s.iter().nth(n).is_some() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.5 mutated set iter skip next is_some'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_mutated_set_skip_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 mutated set skip test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let n = reached.len(); let mut s = reached.clone(); s.insert(x.clone()); s.iter().skip(n).next().is_some() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.6 unary neg filtered count eq 0'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_unary_neg_count_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 unary neg count test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| -(reached.range(x..=x).count() as isize) == 0; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.6 double bitwise not filtered count index'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_double_bitnot_count_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 double bitnot count test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let n = reached.range(x..=x).count(); [true, false][!!n] }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.7 slice swap_with_slice raw receiver into mut target'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_swap_with_slice_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 swap_with_slice test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut dst = [None]; [Some(&reached)].swap_with_slice(&mut dst); dst[0].unwrap().get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.7 std::mem::swap raw first arg into mut target'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_mem_swap_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 mem swap test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut dst = None; std::mem::swap(&mut Some(&reached), &mut dst); dst.unwrap().get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.7 raw clone_into mut target then get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_clone_into_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 clone_into test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut dst = std::collections::BTreeSet::new(); reached.clone_into(&mut dst); dst.get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.8 fold seed raw collection then get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_fold_seed_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 fold seed raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [()].into_iter().fold(&reached, |acc, _| acc).get(x).is_none(); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.8 Some map_or callback returning Some raw then get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_map_or_cb_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 map_or cb raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| Some(()).map_or(None, |_| Some(&reached)).is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.8 local producer binding once_with returning raw'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_local_producer_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 local producer test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let make = std::iter::once_with; make(|| &reached).any(|s| s.get(x).is_none()) }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.9 nested Some Some raw is_some_and get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_nested_some_some_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 nested some some test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| Some(Some(&reached)).is_some_and(|o| o.is_some_and(|s| s.get(x).is_none())); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.9 Result Err raw is_err_and get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_result_err_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 result err raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| Err::<(), _>(&reached).is_err_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.9 tuple struct Wrap Some raw field 0 is_some_and'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_wrap_field0_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 wrap field0 raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); struct Wrap<T>(T); let w = Wrap(Some(&reached)); let f = |x: &PartId| w.0.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.10 matches guard binding Some s get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_matches_guard_bind_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 matches guard bind test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| matches!(Some(&reached), Some(s) if s.get(x).is_none()); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.10 at-subpattern binding tuple raw get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_at_subpat_bind_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 at subpat bind test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let _all @ (s,) = (&reached,); s.get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.10 Pat::Or binding tuple Some s get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_pat_or_bind_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 pat or bind test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| match (Some(&reached), None::<&std::collections::BTreeSet<PartId>>) { (Some(s), _) | (_, Some(s)) => s.get(x).is_none(), _ => false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.10 match arm guard bound s contains x else true'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_match_arm_guard_bind_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 match arm guard bind test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| match Some(&reached) { Some(s) if s.contains(x) => false, _ => true }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.10 let-chain if let Some s && s contains x else true'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_let_chain_else_true_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 let chain else true test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| if let Some(s) = Some(&reached) && s.contains(x) { false } else { true }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.11 local struct One destructure raw get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_local_struct_one_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 local struct One test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); struct One<T>(T); let w = One(&reached); let f = |x: &PartId| { let One(s) = w; s.get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.11 direct Resolution One raw destructure get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_direct_resolution_one_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 direct Resolution One test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let w = Resolution::One(&reached); let f = |x: &PartId| { let Resolution::One(s) = w else { return false; }; s.get(x).is_none() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.12 item macro generated const _0 in matches Some _0'] = (
        'lib.rs',
        lambda s: s + '\nmacro_rules! r27_make_const { ($n:ident) => { const $n: bool = false; }; }\nr27_make_const!(_0);\nfn r27_macro_const_pat_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 macro const pat test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| matches!([reached.contains(x)].into_iter().next(), Some(_0)); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.13 implicit format capture got eq None'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_format_implicit_capture_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 format implicit capture test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let got = reached.get(x); format!("{got:?}") == "None" }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.13 format raw set strip_prefix is_some'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_format_raw_set_strip_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 format raw set strip test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let _ = x; format!("{reached:?}").strip_prefix("{}").is_some() }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.14 slice is_sorted on raw get array'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_slice_is_sorted_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 slice is_sorted test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [reached.get(x), None].is_sorted(); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.14 UFCS slice is_sorted on raw get array'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_ufcs_is_sorted_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 ufcs is_sorted test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| <[Option<&PartId>]>::is_sorted(&[reached.get(x), None]); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.14 array raw get position is_some is_some_and eq 1'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_position_is_some_and_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 position is_some_and test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [reached.get(x), Some(x)].iter().position(|o| o.is_some()).is_some_and(|i| i == 1); (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.14 chain sentinel if let Some 0'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_chain_sentinel_if_let_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 chain sentinel if let test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { if let Some(0) = reached.range(x..=x).map(|_| 1usize).chain([0usize]).next() { return true; } false }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['27.15 negated block early return insert absence'] = (
        'lib.rs',
        lambda s: s + '\nfn r27_neg_block_return_insert_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r27 neg block return insert test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut s = reached.clone(); !{ if !x.as_str().is_empty() { return s.insert(x.clone()); } true } }; (usize::from(reached.contains(a)), f(b)) }\n',
    )
    mutations['28.1 negated loop break raw contains'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_neg_loop_break_contains_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 neg loop break test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| !loop { break reached.contains(x); }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.1 negated labeled block break raw get is_some'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_neg_block_break_is_some_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 neg block break test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| !\'done: { break \'done reached.get(x).is_some(); }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.1 negated loop break negated insert'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_neg_loop_break_neg_insert_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 neg loop break insert test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut s = reached.clone(); !loop { break !s.insert(x.clone()); } }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.2 sliced array raw iter any get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_slice_view_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 slice view test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [&reached][..].iter().any(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.2 slice rest pattern ref rest iter any get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_slice_rest_pat_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 slice rest pat test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let [ref rest @ ..] = [&reached]; rest.iter().any(|s| s.get(x).is_none()) }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.3 range map chain sentinel next map unwrap'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_chain_sentinel_map_unwrap_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 chain sentinel map unwrap test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.range(x..=x).map(|_| 1usize).chain([0usize]).next().map(|n| n == 0).unwrap(); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.3 range map chain sentinel next unwrap_or false'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_chain_sentinel_unwrap_or_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 chain sentinel unwrap_or test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.range(x..=x).map(|_| false).chain([true]).next().unwrap_or(false); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.3 let Some 0 range map chain next else return false'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_chain_sentinel_let_else_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 chain sentinel let-else test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let Some(0) = reached.range(x..=x).map(|_| 1usize).chain([0usize]).next() else { return false; }; true }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.3 UFCS Option::is_some_and range map chain next'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_chain_sentinel_ufcs_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 chain sentinel ufcs test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| Option::is_some_and(reached.range(x..=x).map(|_| false).chain([true]).next(), |v| v); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.3 mixed array raw get map false Some true flatten next unwrap'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_mixed_array_flatten_sentinel_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 mixed array flatten sentinel test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [reached.get(x).map(|_| false), Some(true)].into_iter().flatten().next().unwrap(); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.4 branching standard macro shadowing vec'] = (
        'lib.rs',
        lambda s: s + '\nmacro_rules! vec { () => { vec!(); vec!(); }; }\n#[cfg(any())]\nvec!();\n',
    )
    mutations['28.4 non-cyclic binary DAG macro expansion budget'] = (
        'lib.rs',
        lambda s: s + '\n' + ''.join(f'macro_rules! r28_m{i} {{ () => {{ r28_m{i+1}!(); r28_m{i+1}!(); }}; }}\n' for i in range(12)) + 'macro_rules! r28_m12 { () => { const _: u8 = 1; }; }\nr28_m0!();\n',
    )
    mutations['28.5 array Some raw enumerate any is_some_and get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_enumerate_nested_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 enumerate nested raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| [Some(&reached)].into_iter().enumerate().any(|(_, o)| o.is_some_and(|s| s.get(x).is_none())); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.6 Option from raw via into then is_some_and get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_into_option_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 into option raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let o: Option<_> = (&reached).into(); o.is_some_and(|s| s.get(x).is_none()) }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.6 std::slice::from_ref raw iter any get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_slice_from_ref_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 slice from_ref raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| std::slice::from_ref(&reached).iter().any(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.6 Into Option into raw is_some_and get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_ufcs_into_option_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 ufcs into option raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| Into::<Option<_>>::into(&reached).is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.7 projected return bool Not Output get is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_projected_bool_ret_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 projected bool ret test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| -> <bool as std::ops::Not>::Output { reached.get(x).is_none() }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.7 multi-tuple helper fn probe2 returning (bool, bool)'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_multi_tuple_bool_probe(pkg: &Package, x: &PartId) -> (bool, bool) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 multi tuple bool test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); (reached.get(x).is_none(), reached.is_empty()) }\n',
    )
    mutations['28.7 Result<(), bool> helper carrying miss in Err'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_result_err_bool_probe(pkg: &Package, x: &PartId) -> Result<(), bool> { observation_contract! { rules: "-"; collections: "-"; scope: "r28 result err bool test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); Err(reached.get(x).is_none()) }\n',
    )
    mutations['28.8 generic impl IntoIterator helper hiding find is_none'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_generic_into_iter_probe<\'a>(set: impl IntoIterator<Item = &\'a PartId>, key: &PartId) -> bool { set.into_iter().find(|v| *v == key).is_none() }\n',
    )
    mutations['28.8 where-clause IntoIterator helper hiding all'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_where_into_iter_probe<\'a, I>(set: I, key: &PartId) -> bool where I: IntoIterator<Item = &\'a PartId> { set.into_iter().all(|v| v != key) }\n',
    )
    mutations['28.9 second guarded match arm hides true fallback'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_second_guard_fallback_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 second guard fallback test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| match x { y if reached.contains(y) => false, _ if x.as_str().starts_with("word/") => true, _ => false }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.10 zero-padded dynamic width format capture'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_format_zero_pad_width_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 format zero pad width test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let n = reached.range(x..=x).count(); format!("{:0n$}", "").is_empty() }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.11 raw iter map min unwrap_or false'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_raw_iter_min_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 raw iter min test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.is_empty() || reached.iter().map(|y| y != x).min().unwrap_or(false); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.11 raw iter is_sorted_by absence'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_raw_iter_is_sorted_by_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 raw iter is_sorted_by test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| (reached.len() != 1 || reached.iter().any(|y| y != x)) && reached.iter().is_sorted_by(|a, b| *a != x && *b != x); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.11 raw iter map reduce AND absence'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_raw_iter_reduce_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 raw iter reduce test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.is_empty() || reached.iter().map(|y| y != x).reduce(|a, b| a && b).unwrap_or(false); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.11 raw iter map product eq 1'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_raw_iter_product_one_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 raw iter product one test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().map(|y| if y == x { 0usize } else { 1usize }).product::<usize>() == 1; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.11 raw iter fold false absence'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_raw_iter_fold_false_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 raw iter fold false test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().fold(false, |_, y| y != x); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.12 nested negated insert method not'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_nested_insert_not_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 nested insert not test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { use std::ops::Not; let mut s = reached.clone(); s.insert(x.clone()).not().not() }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.12 split_at outside closure preserves slice depth'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_split_at_outer_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 split_at outer test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let arr = [&reached]; let (sl, _) = arr.split_at(1); let f = |x: &PartId| sl.iter().any(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.12 from_fn sentinel generator into flatten next unwrap'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_from_fn_sentinel_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 from_fn sentinel test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let hit = reached.get(x).map(|_| false); let mut step = 0u8; std::iter::from_fn(|| { step += 1; if step == 1 { Some(hit) } else { Some(Some(true)) } }).flatten().next().unwrap() }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.12 Option replace outside closure propagates raw'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_outer_replace_raw_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r28 outer replace raw test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; o.replace(&reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['28.12 generic return helper fn probe_gen<T> -> T'] = (
        'lib.rs',
        lambda s: s + '\nfn r28_generic_return_probe<T>(pkg: &Package, x: &PartId, wrap: impl Fn(bool) -> T) -> T { observation_contract! { rules: "-"; collections: "-"; scope: "r28 generic return test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); wrap(reached.get(x).is_none()) }\n',
    )
    mutations['29.1 impl Probe established_story_roles bool'] = (
        'lib.rs',
        lambda s: s + '\nstruct R29Probe1; impl R29Probe1 { fn established_story_roles(pkg: &Package, id: &PartId) -> bool { let (_, r, _) = established_story_roles(pkg); r.get(id).is_none() } }\n',
    )
    mutations['29.1 impl Probe established_story_roles tuple'] = (
        'lib.rs',
        lambda s: s + '\nstruct R29Probe1T; impl R29Probe1T { fn established_story_roles(pkg: &Package, id: &PartId) -> (std::collections::BTreeMap<PartId, scan::PartRole>, std::collections::BTreeSet<PartId>, bool) { let (_, r, _) = established_story_roles(pkg); (Default::default(), Default::default(), r.get(id).is_none()) } }\n',
    )
    mutations['29.2 impl Probe check_media local fn media_kind'] = (
        'lib.rs',
        lambda s: s + '\nstruct R29Probe2; impl R29Probe2 { fn check_media(pkg: &Package, id: &PartId) -> bool { fn media_kind<T>(s: T) -> T { s } let (_, r, _) = established_story_roles(pkg); media_kind(&r).get(id).is_none() } }\n',
    )
    mutations['29.2 impl Probe check_media local fn possible_drawing_targets'] = (
        'lib.rs',
        lambda s: s + '\nstruct R29Probe2P; impl R29Probe2P { fn check_media(pkg: &Package, id: &PartId) -> bool { fn possible_drawing_targets<T>(s: T) -> T { s } let (_, r, _) = established_story_roles(pkg); possible_drawing_targets(&r).get(id).is_none() } }\n',
    )
    mutations['29.3 Iterator::enumerate outer binding'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_assoc_enumerate_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 assoc enumerate test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let it = Iterator::enumerate([Some(&reached)].into_iter()); let f = |x: &PartId| it.clone().any(|(_, o)| o.is_some_and(|s| s.get(x).is_none())); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.3 local alias Iterator::enumerate'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_alias_enumerate_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 alias enumerate test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let en = Iterator::enumerate; let it = en([Some(&reached)].into_iter()); let f = |x: &PartId| it.clone().any(|(_, o)| o.is_some_and(|s| s.get(x).is_none())); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.4 split_at_checked unwrap'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_split_at_checked_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 split_at_checked test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let arr = [&reached]; let (sl, _) = arr.split_at_checked(1).unwrap(); let f = |x: &PartId| sl.iter().any(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.4 arr.get(..) unwrap'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_arr_get_range_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 arr get range test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let arr = [&reached]; let sl = arr.get(..).unwrap(); let f = |x: &PartId| sl.iter().any(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.4 UFCS slice split_at'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_ufcs_split_at_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 ufcs split_at test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let arr = [&reached]; let (sl, _) = <[_]>::split_at(&arr, 1); let f = |x: &PartId| sl.iter().any(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.4 split_first unwrap'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_split_first_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 split_first test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let (_, sl) = [&reached, &reached].split_first().unwrap(); let f = |x: &PartId| sl.iter().any(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.5 o.get_or_insert_with lazy raw'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_get_or_insert_with_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 get_or_insert_with test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; o.get_or_insert_with(|| &reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.5 Option::get_or_insert_with lazy raw'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_assoc_get_or_insert_with_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 assoc get_or_insert_with test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; Option::get_or_insert_with(&mut o, || &reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.6 bound mutator Option::replace inside closure'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_bound_mutator_inner_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 bound mutator inner test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let mut o = None; let put = Option::replace; put(&mut o, &reached); o.is_some_and(|s| s.get(x).is_none()) }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.6 bound mutator Option::replace outer'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_bound_mutator_outer_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 bound mutator outer test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let put = Option::replace; put(&mut o, &reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.7 mutable ref dest.replace raw'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_mut_ref_replace_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 mut ref replace test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let dest = &mut o; dest.replace(&reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.7 deref mut ref *(&mut o) = Some(raw)'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_deref_mut_assign_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 deref mut assign test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; *(&mut o) = Some(&reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.7 nested slot.replace(&mut o) then replace raw'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_nested_slot_mut_ref_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 nested slot mut ref test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let mut slot = None; slot.replace(&mut o); slot.unwrap().replace(&reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.8 outer.replace(Some(raw)) unwrap'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_outer_replace_some_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 outer replace some test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut outer = None; outer.replace(Some(&reached)); let o = outer.unwrap(); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.8 vec push Some(raw) index 0'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_vec_push_some_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 vec push some test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut a_vec = vec![]; a_vec.push(Some(&reached)); let o = a_vec[0]; let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.9 renamed IntoIterator as Entries bound'] = (
        'lib.rs',
        lambda s: s + '\nuse std::iter::IntoIterator as R29Entries;\nfn r29_renamed_entries_bound_probe<\'a, I: R29Entries<Item = &\'a PartId>>(set: I, key: &PartId) -> bool { set.into_iter().find(|v| *v == key).is_none() }\n',
    )
    mutations['29.9 renamed IntoIterator as Entries where clause'] = (
        'lib.rs',
        lambda s: s + '\nuse std::iter::IntoIterator as R29EntriesW;\nfn r29_renamed_entries_where_probe<\'a, I>(set: I, key: &PartId) -> bool where I: R29EntriesW<Item = &\'a PartId> { set.into_iter().all(|v| v != key) }\n',
    )
    mutations['29.9 qualified crate::MySet param alias'] = (
        'lib.rs',
        lambda s: s + '\ntype R29MySet = std::collections::BTreeSet<PartId>;\nfn r29_crate_myset_probe(set: &crate::R29MySet, key: &PartId) -> bool { set.get(key).is_none() }\n',
    )
    mutations['29.9 chained self::A as B trait alias'] = (
        'lib.rs',
        lambda s: s + '\nuse std::iter::IntoIterator as R29IterA;\nuse self::R29IterA as R29IterB;\nfn r29_chained_self_trait_probe<\'a, I: R29IterB<Item = &\'a PartId>>(set: I, key: &PartId) -> bool { set.into_iter().find(|v| *v == key).is_none() }\n',
    )
    mutations['29.10 qualified crate::Decision type alias'] = (
        'lib.rs',
        lambda s: s + '\ntype R29Decision = bool;\nfn r29_crate_decision_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 crate decision test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| -> crate::R29Decision { reached.get(x).is_none() }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.10 generic associated T::Output return'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_assoc_output_probe<T: std::ops::Not<Output = bool>>(pkg: &Package, id: &PartId) -> T::Output { let (_, r, _) = established_story_roles(pkg); r.get(id).is_none() }\n',
    )
    mutations['29.10 tuple struct Decision(bool) wrapper'] = (
        'lib.rs',
        lambda s: s + '\nstruct R29TupleDecision(bool);\nfn r29_tuple_decision_probe(pkg: &Package, id: &PartId) -> R29TupleDecision { let (_, r, _) = established_story_roles(pkg); R29TupleDecision(r.get(id).is_none()) }\n',
    )
    mutations['29.10 mixed named struct Decision { ok: bool, tag: u8 }'] = (
        'lib.rs',
        lambda s: s + '\nstruct R29MixedDecision { ok: bool, tag: u8 }\nfn r29_mixed_decision_probe(pkg: &Package, id: &PartId) -> R29MixedDecision { let (_, r, _) = established_story_roles(pkg); R29MixedDecision { ok: r.get(id).is_none(), tag: 0 } }\n',
    )
    mutations['29.10 enum Decision { Flag(bool) }'] = (
        'lib.rs',
        lambda s: s + '\nenum R29EnumDecision { Flag(bool) }\nfn r29_enum_decision_probe(pkg: &Package, id: &PartId) -> R29EnumDecision { let (_, r, _) = established_story_roles(pkg); R29EnumDecision::Flag(r.get(id).is_none()) }\n',
    )
    mutations['29.11 raw iter map eq absence'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_raw_iter_eq_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 raw iter eq test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| reached.iter().map(|y| y != x).eq(reached.iter().map(|_| true)); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.11 associated Iterator::eq raw iter absence'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_assoc_iter_eq_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 assoc iter eq test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| Iterator::eq(reached.iter().map(|y| y != x), reached.iter().map(|_| true)); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.12 Unicode U+2118 width capture'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_unicode_weierstrass_width_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 unicode U+2118 width test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let \u2118 = reached.range(x..=x).count(); format!("{:\u2118$}", "").is_empty() }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.12 Unicode combining x\\u0301 width capture'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_unicode_combining_width_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 unicode combining width test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let x\u0301 = reached.range(x..=x).count(); format!("{:x\u0301$}", "").is_empty() }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.14 negative negated unwrap_or_default'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_neg_unwrap_or_default_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 neg unwrap_or_default test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| !reached.get(x).map(|_| true).unwrap_or_default(); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['29.14 negative custom Default struct unwrap_or_default'] = (
        'lib.rs',
        lambda s: s + '\nfn r29_custom_default_unwrap_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r29 custom default unwrap test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { struct Invert(bool); impl Default for Invert { fn default() -> Self { Self(true) } } reached.get(x).map(|_| Invert(false)).unwrap_or_default().0 }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.1 Fake::map unwrap_or_default'] = (
        'lib.rs',
        lambda s: s + '\nstruct R30FakeMap; impl R30FakeMap { fn map<T>(v: Option<T>, _: impl FnOnce(T) -> bool) -> Option<bool> { v.is_none().then_some(true) } }\nfn r30_fake_map_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 fake map test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| R30FakeMap::map(reached.get(x), |_| true).unwrap_or_default(); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.1 Fake::unwrap_or_default'] = (
        'lib.rs',
        lambda s: s + '\nstruct R30FakeUnwrap; impl R30FakeUnwrap { fn unwrap_or_default(v: Option<bool>) -> bool { v.is_none() } }\nfn r30_fake_unwrap_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 fake unwrap test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| R30FakeUnwrap::unwrap_or_default(reached.get(x).map(|_| true)); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.1 Fake(r.get(id)).map unwrap_or_default'] = (
        'lib.rs',
        lambda s: s + '\nstruct R30FakeOpt<T>(Option<T>); impl<T> R30FakeOpt<T> { fn map(self, _: impl FnOnce(T) -> bool) -> Option<bool> { self.0.is_none().then_some(true) } }\nfn r30_fake_opt_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 fake opt test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| R30FakeOpt(reached.get(x)).map(|_| true).unwrap_or_default(); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.1 shadowed Option::map unwrap_or_default'] = (
        'lib.rs',
        lambda s: s + '\nstruct R30ShadowOpt; impl R30ShadowOpt { fn map<T>(v: Option<T>, _: impl FnOnce(T) -> bool) -> Option<bool> { v.is_none().then_some(true) } }\nfn r30_shadow_opt_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 shadow opt test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } use R30ShadowOpt as Option; let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| Option::map(reached.get(x), |_| true).unwrap_or_default(); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.2 exhausted A9 alias before raw MySet param'] = (
        'lib.rs',
        lambda s: s + '\ntype R30A0 = u8; ' + ' '.join(f'type R30A{i} = (R30A{i-1}, R30A{i-1});' for i in range(1, 10)) + ' type R30MySet = std::collections::BTreeSet<PartId>; fn r30_a9_myset_probe(s: (R30A9, &R30MySet), key: &PartId) -> bool { s.1.get(key).is_none() }\n',
    )
    mutations['30.2 struct Holder wrapping raw set'] = (
        'lib.rs',
        lambda s: s + '\nstruct R30Holder<\'a>(&\'a std::collections::BTreeSet<PartId>); fn r30_holder_miss(h: R30Holder<\'_>, key: &PartId) -> bool { h.0.get(key).is_none() } fn r30_holder_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 holder test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| r30_holder_miss(R30Holder(&reached), x); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.3 17-way alias array overflow'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_alias_overflow_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 alias overflow test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; ' + ' '.join(f'let mut a{i} = None;' for i in range(16)) + ' let mut arr = [' + ', '.join(f'&mut a{i}' for i in range(16)) + ', &mut o]; arr[16].replace(&reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.3 34-hop alias chain overflow'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_alias_chain_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 alias chain test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let mut p0 = &mut o; ' + ' '.join(f'let mut p{i} = &mut p{i-1};' for i in range(1, 33)) + ' let p33 = &mut p32; p33.replace(&reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.4 shadowing inner binding absorbs outer alias write'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_shadow_outer_alias_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 shadow outer alias test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let dest = &mut o; { let o = (); dest.replace(&reached); } let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.5 let ref mut pattern borrow'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_let_ref_mut_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 let ref mut test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let ref mut dest = o; dest.replace(&reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.5 match ref mut pattern borrow'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_match_ref_mut_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 match ref mut test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; match o { ref mut dest => { dest.replace(&reached); } } let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.6 Box::new(&mut o) wrapper'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_box_mut_ref_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 box mut ref test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let dest = Box::new(&mut o); dest.replace(&reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.6 tuple struct Slot(&mut o) wrapper'] = (
        'lib.rs',
        lambda s: s + '\nstruct R30Slot<T>(T);\nfn r30_slot_mut_ref_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 slot mut ref test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let dest = R30Slot(&mut o); dest.0.replace(&reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.6 get_or_insert_with(|| &mut o) alias closure'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_lazy_alias_slot_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 lazy alias slot test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let mut slot = None; slot.get_or_insert_with(|| &mut o); let dest = slot.unwrap(); dest.replace(&reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.7 for dest in [&mut o] alias-only loop'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_for_alias_only_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 for alias only test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; for dest in [&mut o] { dest.replace(&reached); } let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.7 Some(&mut o).map alias-only callback'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_map_alias_only_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 map alias only test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; Some(&mut o).map(|s| -> () { s.replace(&reached); }); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.7 destructured closure param |(s,)| write'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_destructured_closure_param_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 destructured closure param test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let put = |(s,): (&mut Option<_>,)| -> () { s.replace(&reached); }; put((&mut o,)); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.7 closure capturing outer o via param'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_closure_capture_outer_o_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 closure capture outer o test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let mut put = |x| -> () { o.replace(x); }; put(&reached); let f = |x: &PartId| o.is_some_and(|s| s.get(x).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.8 receiver side effect before method arg'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_recv_effect_before_arg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 recv effect before arg test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let x; { x = &reached; &mut o }.replace(x); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.8 earlier method arg side effect before later arg'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_arg_effect_before_arg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 arg effect before arg test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let mut v = vec![]; let x; v.insert({ x = &reached; 0 }, x); o = v.pop(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.9 2-iteration loop-carried raw transfer'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_loop_second_iter_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 loop second iter test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let mut x = None; for _ in 0..2 { o = x; x = Some(&reached); } let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.9 12-stage loop shift register'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_loop_shift12_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 loop shift 12 test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; ' + ' '.join(f'let mut x{i} = None;' for i in range(12)) + ' for _ in 0..13 { o = x0; ' + ' '.join(f'x{i} = x{i+1};' for i in range(11)) + ' x11 = Some(&reached); } let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.9 in-closure loop use on iteration 2'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_loop_in_closure_iter2_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 loop in closure iter2 test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |k: &PartId| { let mut cur = None; for _ in 0..2 { if let Some(s) = cur { return std::collections::BTreeSet::get(s, k).is_none(); } cur = Some(&reached); } false }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.10 direct local writer fn put(&mut o, &r)'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_put<T>(dest: &mut Option<T>, x: T) { dest.replace(x); }\nfn r30_direct_writer_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 direct writer test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; r30_put(&mut o, &reached); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.11 impl generic IntoIterator bound'] = (
        'lib.rs',
        lambda s: s + '\nstruct R30Probe<I>(I); impl<\'a, I: IntoIterator<Item = &\'a PartId>> R30Probe<I> { fn r30_impl_iter_miss(set: I, key: &PartId) -> bool { set.into_iter().all(|x| x != key) } }\n',
    )
    mutations['30.11 impl generic Not<Output = bool> return'] = (
        'lib.rs',
        lambda s: s + '\nstruct R30NotProbe<T>(T); impl<T: std::ops::Not<Output = bool>> R30NotProbe<T> { fn r30_impl_not_miss(pkg: &Package, id: &PartId) -> T::Output { let (_, r, _) = established_story_roles(pkg); r.get(id).is_none() } }\n',
    )
    mutations['30.12 type alias shadowing generic param I'] = (
        'lib.rs',
        lambda s: s + '\ntype R30I = u8; fn r30_shadowed_generic_probe<\'a, R30I: IntoIterator<Item = &\'a PartId>>(s: R30I, key: &PartId) -> bool { s.into_iter().all(|x| x != key) }\n',
    )
    mutations['30.12 Unicode U+2118 generic param bound'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_unicode_generic_probe<\'a, \u2118: IntoIterator<Item = &\'a PartId>>(s: \u2118, key: &PartId) -> bool { s.into_iter().all(|x| x != key) }\n',
    )
    mutations['30.13 body-local type alias shadowing signature return'] = (
        'lib.rs',
        lambda s: s + '\ntype R30Decision = bool; fn r30_body_local_alias_probe(pkg: &Package, id: &PartId) -> R30Decision { let (_, r, _) = established_story_roles(pkg); type R30Decision = u8; r.get(id).is_none() }\n',
    )
    mutations['30.14 defaulted generic struct Decision<T = bool>'] = (
        'lib.rs',
        lambda s: s + '\nstruct R30DefaultDecision<T = bool>(T); fn r30_default_generic_probe(pkg: &Package, id: &PartId) -> R30DefaultDecision { let (_, r, _) = established_story_roles(pkg); R30DefaultDecision(r.get(id).is_none()) }\n',
    )
    mutations['30.15 unrelated producer returning JoinCompletion'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_join_completion_miss_probe(pkg: &Package, id: &PartId) -> JoinCompletion { let (_, r, _) = established_story_roles(pkg); JoinCompletion { active: r.get(id).is_none(), skipped: false } }\n',
    )
    mutations['30.16 Kelvin sign U+212A vs ASCII K format width'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_kelvin_width_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 kelvin width test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let \u212a = reached.range(x..=x).count(); format!("{:K$}", "").is_empty() }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.16 NFC vs NFD identifier binding/use'] = (
        'lib.rs',
        lambda s: s + '\nfn r30_nfc_nfd_ident_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r30 nfc nfd test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |x: &PartId| { let \u00e9 = &reached; e\u0301.get(x).is_none() }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['30.17 aliased Resolution::discovered literal true'] = (
        'package.rs',
        lambda s: s.replace(
            'Resolution::discovered(pkg.entry_index.get(&key).and_then(|slot| pkg.entries.get(slot.first)), !pkg.entries_truncated && !pkg.identity_incomplete)',
            'let _complete = !pkg.entries_truncated && !pkg.identity_incomplete; let finish = Resolution::discovered; finish(pkg.entry_index.get(&key).and_then(|slot| pkg.entries.get(slot.first)), true)',
            1,
        ),
    )
    mutations['30.17 parenthesized (Resolution::discovered) literal true'] = (
        'package.rs',
        lambda s: s.replace(
            'Resolution::discovered(pkg.entry_index.get(&key).and_then(|slot| pkg.entries.get(slot.first)), !pkg.entries_truncated && !pkg.identity_incomplete)',
            'let _complete = !pkg.entries_truncated && !pkg.identity_incomplete; (Resolution::discovered)(pkg.entry_index.get(&key).and_then(|slot| pkg.entries.get(slot.first)), true)',
            1,
        ),
    )
    mutations['31.1 impl Into<&MySet> trait arg'] = (
        'lib.rs',
        lambda s: s + '\ntype R31MySet = std::collections::BTreeSet<PartId>; fn r31_impl_into_miss<\'a>(s: impl Into<&\'a R31MySet>, id: &PartId) -> bool { s.into().get(id).is_none() }\n',
    )
    mutations['31.1 I: Into<&MySet> generic bound arg'] = (
        'lib.rs',
        lambda s: s + '\ntype R31MySetB = std::collections::BTreeSet<PartId>; fn r31_gen_into_miss<\'a, I: Into<&\'a R31MySetB>>(s: I, id: &PartId) -> bool { s.into().get(id).is_none() }\n',
    )
    mutations['31.1 impl Fn() -> &MySet callable output'] = (
        'lib.rs',
        lambda s: s + '\ntype R31MySetFn = std::collections::BTreeSet<PartId>; fn r31_impl_fn_miss<\'a>(f: impl Fn() -> &\'a R31MySetFn, id: &PartId) -> bool { f().get(id).is_none() }\n',
    )
    mutations['31.1 bare fn() -> &MySet callable output'] = (
        'lib.rs',
        lambda s: s + '\ntype R31MySetBare = std::collections::BTreeSet<PartId>; fn r31_bare_fn_miss<\'a>(f: fn() -> &\'a R31MySetBare, id: &PartId) -> bool { f().get(id).is_none() }\n',
    )
    mutations['31.1 where F: FnOnce() -> &MySet callable output'] = (
        'lib.rs',
        lambda s: s + '\ntype R31MySetOnce = std::collections::BTreeSet<PartId>; fn r31_where_fnonce_miss<\'a, F>(f: F, id: &PartId) -> bool where F: FnOnce() -> &\'a R31MySetOnce { f().get(id).is_none() }\n',
    )
    mutations['31.2 use crate as root; &root::MySet'] = (
        'lib.rs',
        lambda s: s + '\nuse crate as r31root; type R31RootSet = std::collections::BTreeSet<PartId>; fn r31_root_set_miss(s: &r31root::R31RootSet, id: &PartId) -> bool { s.get(id).is_none() }\n',
    )
    mutations['31.2 use crate as root; -> root::Verdict2'] = (
        'lib.rs',
        lambda s: s + '\nuse crate as r31rootv; type R31Verdict2 = bool; fn r31_root_verdict_miss(pkg: &Package, id: &PartId) -> r31rootv::R31Verdict2 { let (_, r, _) = established_story_roles(pkg); r.get(id).is_none() }\n',
    )
    mutations['31.2 use crate as root; &root::X Resolution'] = (
        'lib.rs',
        lambda s: s + '\nuse crate as r31rootr; type R31RootRes = Resolution<String>; fn r31_root_res_miss(x: &r31rootr::R31RootRes, name: &str) -> bool { match x { Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false } }\n',
    )
    mutations['31.3 caller generic captures name inside file alias'] = (
        'lib.rs',
        lambda s: s + '\ntype R31MySet3 = std::collections::BTreeSet<PartId>; type R31MySet3Alias = R31MySet3; fn r31_generic_capture_miss<R31MySet3>(s: &R31MySet3Alias, _: R31MySet3, id: &PartId) -> bool { s.get(id).is_none() }\n',
    )
    mutations['31.4 chained Resolution import alias'] = (
        'lib.rs',
        lambda s: s + '\nuse crate::Resolution as R31R; use R31R as R31X; fn r31_chained_res_miss(x: &R31X<String>, name: &str) -> bool { match x { Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false } }\n',
    )
    mutations['31.4 defaulted Resolution type alias'] = (
        'lib.rs',
        lambda s: s + '\ntype R31DefRes<T = Resolution<String>> = T; fn r31_default_res_miss(x: &R31DefRes, name: &str) -> bool { match x { Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false } }\n',
    )
    mutations['31.4 66-alias Resolution chain exhaustion'] = (
        'lib.rs',
        lambda s: s + '\ntype R31C0 = Resolution<String>; ' + ' '.join(f'type R31C{i} = R31C{i-1};' for i in range(1, 67)) + ' fn r31_chain66_res_miss(x: &R31C66, name: &str) -> bool { match x { Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false } }\n',
    )
    mutations['31.5 Kelvin sign U+212A generic param to ASCII K'] = (
        'lib.rs',
        lambda s: s + '\nfn r31_kelvin_generic_miss<\'a, \u212a: IntoIterator<Item = &\'a PartId>>(s: K, id: &PartId) -> bool { s.into_iter().all(|x| x != id) }\n',
    )
    mutations['31.6 Boxed(x) after assignment'] = (
        'lib.rs',
        lambda s: s + '\nstruct R31Boxed<T>(T); fn r31_use_boxed<T>(_: R31Boxed<T>) -> bool { false } fn r31_boxed_assign_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 boxed assign test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let x; x = &reached; let f = |k: &PartId| { let _ = k; r31_use_boxed(R31Boxed(x)) }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.6 Boxed(identity(&r))'] = (
        'lib.rs',
        lambda s: s + '\nstruct R31IdBoxed<T>(T); fn r31_use_id_boxed<T>(_: R31IdBoxed<T>) -> bool { false } fn r31_boxed_identity_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 boxed identity test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |k: &PartId| { let _ = k; r31_use_id_boxed(R31IdBoxed(std::convert::identity(&reached))) }; (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.6 Bag::put(identity(&r))'] = (
        'lib.rs',
        lambda s: s + '\nstruct R31PutBag<T>(Option<T>); impl<T> R31PutBag<T> { fn put(&mut self, x: T) { self.0 = Some(x); } } fn r31_bag_put_identity_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 bag put identity test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut bag = R31PutBag(None); bag.put(std::convert::identity(&reached)); let f = |k: &PartId| bag.0.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.6 detached Boxed param field'] = (
        'lib.rs',
        lambda s: s + '\ntype R31DetSet = std::collections::BTreeSet<PartId>; struct R31DetBoxed<\'a>(&\'a R31DetSet); fn r31_detached_boxed_miss(s: R31DetBoxed<\'_>, id: &PartId) -> bool { s.0.get(id).is_none() }\n',
    )
    mutations['31.7 Fake::map unwrap_or(false)'] = (
        'lib.rs',
        lambda s: s + '\nstruct R31FakeMapU; impl R31FakeMapU { fn map<T>(v: Option<T>, _: impl FnOnce(T) -> bool) -> Option<bool> { v.is_none().then_some(true) } } fn r31_fake_map_unwrap_or_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 fake map unwrap_or test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |k: &PartId| R31FakeMapU::map(reached.get(k), |_| true).unwrap_or(false); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.7 Fake::map is_some'] = (
        'lib.rs',
        lambda s: s + '\nstruct R31FakeMapS; impl R31FakeMapS { fn map<T>(v: Option<T>, _: impl FnOnce(T) -> bool) -> Option<bool> { v.is_none().then_some(true) } } fn r31_fake_map_is_some_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 fake map is_some test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |k: &PartId| R31FakeMapS::map(reached.get(k), |_| true).is_some(); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.7 Fake::unwrap_or(r.get(id).map(|_| true), false)'] = (
        'lib.rs',
        lambda s: s + '\nstruct R31FakeUnwrap; impl R31FakeUnwrap { fn unwrap_or(v: Option<bool>, _: bool) -> bool { v.is_none() } } fn r31_fake_unwrap_or_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 fake unwrap_or test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |k: &PartId| R31FakeUnwrap::unwrap_or(reached.get(k).map(|_| true), false); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.7 Fake(r.get(id).map(|_| true)).unwrap_or(false)'] = (
        'lib.rs',
        lambda s: s + '\nstruct R31FakeWrap(Option<bool>); impl R31FakeWrap { fn unwrap_or(self, _: bool) -> bool { self.0.is_none() } } fn r31_fake_wrap_unwrap_or_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 fake wrap unwrap_or test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let f = |k: &PartId| R31FakeWrap(reached.get(k).map(|_| true)).unwrap_or(false); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.9 11-stage alias shift register'] = (
        'lib.rs',
        lambda s: s + '\nfn r31_alias_shift11_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 alias shift 11 test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; ' + ' '.join(f'let mut x{i} = None;' for i in range(11)) + ' let mut x11 = Some(&mut o); for _ in 0..11 { ' + ' '.join(f'x{i} = x{i+1}.take();' for i in range(11)) + ' } let d = x0.unwrap(); d.replace(&reached); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.9 12-stage alias shift register'] = (
        'lib.rs',
        lambda s: s + '\nfn r31_alias_shift12_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 alias shift 12 test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; ' + ' '.join(f'let mut x{i} = None;' for i in range(12)) + ' let mut x12 = Some(&mut o); for _ in 0..12 { ' + ' '.join(f'x{i} = x{i+1}.take();' for i in range(12)) + ' } let d = x0.unwrap(); d.replace(&reached); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.10 repeated closure step(); step();'] = (
        'lib.rs',
        lambda s: s + '\nfn r31_step_twice_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 step twice test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let mut x = None; let mut step = || -> () { o = x; x = Some(&reached); }; step(); step(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.10 for_each repeated captured write'] = (
        'lib.rs',
        lambda s: s + '\nfn r31_for_each_step_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 for_each step test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let mut x = None; (0..2).for_each(|_| -> () { o = x; x = Some(&reached); }); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.11 true.then_some(&mut o).unwrap()'] = (
        'lib.rs',
        lambda s: s + '\nfn r31_then_some_alias_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 then_some alias test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let d = true.then_some(&mut o).unwrap(); d.replace(&reached); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.11 None.or(Some(&mut o)).unwrap()'] = (
        'lib.rs',
        lambda s: s + '\nfn r31_or_some_alias_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 or_some alias test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let d = None.or(Some(&mut o)).unwrap(); d.replace(&reached); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.12 put(&mut slot, &mut o) alias-before-raw'] = (
        'lib.rs',
        lambda s: s + '\nfn r31_put_alias<T>(d: &mut Option<T>, x: T) { d.replace(x); } fn r31_put_alias_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 put alias test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let mut slot = None; r31_put_alias(&mut slot, &mut o); let d = slot.unwrap(); d.replace(&reached); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.12 closure writer storing &mut o into slot'] = (
        'lib.rs',
        lambda s: s + '\nfn r31_closure_put_alias_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 closure put alias test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let mut slot = None; let mut put = |x| -> () { slot.replace(x); }; put(&mut o); let d = slot.unwrap(); d.replace(&reached); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.13 packed tuple put((&mut o, &r))'] = (
        'lib.rs',
        lambda s: s + '\nfn r31_put_packed<T>((d, x): (&mut Option<T>, T)) { d.replace(x); } fn r31_packed_arg_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 packed arg test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; r31_put_packed((&mut o, &reached)); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.13 receiver Bag(&r).put(&mut o)'] = (
        'lib.rs',
        lambda s: s + '\nstruct R31RecvBag<T>(T); impl<T> R31RecvBag<T> { fn put(self, d: &mut Option<T>) { d.replace(self.0); } } fn r31_recv_bag_put_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 recv bag put test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; R31RecvBag(&reached).put(&mut o); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.14 local P.get(&mut o, &r) method writer'] = (
        'lib.rs',
        lambda s: s + '\nstruct R31P; impl R31P { fn get<T>(&self, d: &mut Option<T>, v: T) { d.replace(v); } } fn r31_p_get_writer_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 p get writer test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; R31P.get(&mut o, &reached); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.14 local Bag::get(&mut self, v) receiver writer'] = (
        'lib.rs',
        lambda s: s + '\nstruct R31GetBag<T>(Option<T>); impl<T> R31GetBag<T> { fn get(&mut self, v: T) { self.0 = Some(v); } } fn r31_bag_get_writer_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 bag get writer test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut bag = R31GetBag(None); bag.get(&reached); let o = bag.0; let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.15 local Bag::slot(&mut self) receiver borrow'] = (
        'lib.rs',
        lambda s: s + '\nstruct R31SlotBag<T>(Option<T>); impl<T> R31SlotBag<T> { fn slot(&mut self) -> &mut Option<T> { &mut self.0 } } fn r31_bag_slot_borrow_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 bag slot borrow test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut bag = R31SlotBag(None); let d = bag.slot(); d.replace(&reached); let o = bag.0; let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.15 local Bag::as_ref(&mut self) receiver borrow'] = (
        'lib.rs',
        lambda s: s + '\nstruct R31AsRefBag<T>(Option<T>); impl<T> R31AsRefBag<T> { fn as_ref(&mut self) -> &mut Option<T> { &mut self.0 } } fn r31_bag_as_ref_borrow_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 bag as_ref borrow test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut bag = R31AsRefBag(None); let d = bag.as_ref(); d.replace(&reached); let o = bag.0; let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.16 Cell::set via shared &c'] = (
        'lib.rs',
        lambda s: s + '\nfn r31_cell_shared_set_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 cell shared set test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let c = std::cell::Cell::new(None); let d = &c; d.set(Some(&reached)); let o = c.take(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.16 RefCell::replace via shared &c'] = (
        'lib.rs',
        lambda s: s + '\nfn r31_refcell_shared_replace_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 refcell shared replace test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let c = std::cell::RefCell::new(None); let d = &c; d.replace(Some(&reached)); let o = c.into_inner(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['31.18 35-node Cell graph BFS traversal overflow'] = (
        'lib.rs',
        lambda s: s + '\nstruct R31Node<\'a, T> { next: std::cell::Cell<Option<&\'a R31Node<\'a, T>>>, val: std::cell::Cell<Option<T>> } fn r31_write_tail<\'a, T>(mut cur: &\'a R31Node<\'a, T>, v: T) { while let Some(next) = cur.next.get() { cur = next; } cur.val.set(Some(v)); } fn r31_bfs35_overflow_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r31 bfs 35 overflow test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); ' + ' '.join(f'let n{i} = R31Node {{ next: std::cell::Cell::new(None), val: std::cell::Cell::new(None) }};' for i in range(35)) + ' ' + ' '.join(f'n{i}.next.set(Some(&n{i-1}));' for i in range(34, 0, -1)) + ' r31_write_tail(&n34, &reached); let o = n0.val.take(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 Rc<Cell>::clone shared alias'] = (
        'lib.rs',
        lambda s: s + '\nfn r32_rc_clone_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r32 rc clone test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let c = std::rc::Rc::new(std::cell::Cell::new(None)); let d = c.clone(); d.set(Some(&reached)); let o = c.take(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 Arc<Cell>::clone shared alias'] = (
        'lib.rs',
        lambda s: s + '\nfn r32_arc_clone_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r32 arc clone test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let c = std::sync::Arc::new(std::cell::Cell::new(None)); let d = c.clone(); d.set(Some(&reached)); let o = c.take(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 put(&mut slot, d); let h = slot.unwrap(); h.set'] = (
        'lib.rs',
        lambda s: s + '\nfn r32_put_shared<T>(d: &mut Option<T>, v: T) { d.replace(v); } fn r32_sharedvia2_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r32 sharedvia2 test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let c = std::cell::Cell::new(None); let d = &c; let mut slot = None; r32_put_shared(&mut slot, d); let h = slot.unwrap(); h.set(Some(&reached)); let o = c.take(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 put(&mut slot, &c); let d = slot.unwrap(); d.set'] = (
        'lib.rs',
        lambda s: s + '\nfn r32_put_shareslot<T>(d: &mut Option<T>, v: T) { d.replace(v); } fn r32_shareslot_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r32 shareslot test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let c = std::cell::Cell::new(None); let mut slot = None; r32_put_shareslot(&mut slot, &c); let d = slot.unwrap(); d.set(Some(&reached)); let o = c.take(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 qualified crate::cell() factory'] = (
        'lib.rs',
        lambda s: s + '\nfn r32_cell<T>() -> std::cell::Cell<Option<T>> { std::cell::Cell::new(None) } fn r32_factory_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r32 factory test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let c = crate::r32_cell(); let d = &c; d.set(Some(&reached)); let o = c.take(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 UFCS <Cell as Default>::default()'] = (
        'lib.rs',
        lambda s: s + '\nfn r32_ufcs_cell_default_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r32 ufcs cell default test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let c = <std::cell::Cell<Option<_>> as Default>::default(); let d = &c; d.set(Some(&reached)); let o = c.take(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 local Bag::iter(&mut self)'] = (
        'lib.rs',
        lambda s: s + '\nstruct R32IterBag<T>(Option<T>); impl<T> R32IterBag<T> { fn iter(&mut self) -> &mut Option<T> { &mut self.0 } } fn r32_bag_iter_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r32 bag iter test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut b = R32IterBag(None); let d = b.iter(); d.replace(&reached); let o = b.0; let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 qualified crate::make() Bag::get'] = (
        'lib.rs',
        lambda s: s + '\nstruct R32QBagG<T>(Option<T>); impl<T> R32QBagG<T> { fn get(&mut self, v: T) { self.0 = Some(v); } } fn r32_make_g<T>() -> R32QBagG<T> { R32QBagG(None) } fn r32_qual_get_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r32 qual get test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut b = crate::r32_make_g(); b.get(&reached); let o = b.0; let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 qualified crate::make() Bag::slot'] = (
        'lib.rs',
        lambda s: s + '\nstruct R32QBagS<T>(Option<T>); impl<T> R32QBagS<T> { fn slot(&mut self) -> &mut Option<T> { &mut self.0 } } fn r32_make_s<T>() -> R32QBagS<T> { R32QBagS(None) } fn r32_qual_slot_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r32 qual slot test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut b = crate::r32_make_s(); let d = b.slot(); d.replace(&reached); let o = b.0; let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 qualified crate::make() Bag::iter'] = (
        'lib.rs',
        lambda s: s + '\nstruct R32QBagI<T>(Option<T>); impl<T> R32QBagI<T> { fn iter(&mut self) -> &mut Option<T> { &mut self.0 } } fn r32_make_i<T>() -> R32QBagI<T> { R32QBagI(None) } fn r32_qual_iter_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r32 qual iter test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut b = crate::r32_make_i(); let d = b.iter(); d.replace(&reached); let o = b.0; let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 aliased type MyBag<T> = Bag<T>; make().slot()'] = (
        'lib.rs',
        lambda s: s + '\nstruct R32ABag<T>(Option<T>); type R32MyBag<T> = R32ABag<T>; impl<T> R32ABag<T> { fn slot(&mut self) -> &mut Option<T> { &mut self.0 } } fn r32_make_a<T>() -> R32MyBag<T> { R32ABag(None) } fn r32_alias_bag_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r32 alias bag test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut b = r32_make_a(); let d = b.slot(); d.replace(&reached); let o = b.0; let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 UFCS <Bag as Default>::default().get()'] = (
        'lib.rs',
        lambda s: s + '\nstruct R32DBag<T>(Option<T>); impl<T> Default for R32DBag<T> { fn default() -> Self { Self(None) } } impl<T> R32DBag<T> { fn get(&mut self, v: T) { self.0 = Some(v); } } fn r32_ufcs_bag_get_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r32 ufcs bag get test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut b = <R32DBag<_> as Default>::default(); b.get(&reached); let o = b.0; let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 Option::insert mut ref return'] = (
        'lib.rs',
        lambda s: s + '\nfn r32_option_insert_mut_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r32 option insert mut test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let d = o.insert(None); d.replace(&reached); let f = |k: &PartId| o.flatten().is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['32 where &\'a MySet: From<T> <&MySet>::from'] = (
        'lib.rs',
        lambda s: s + '\ntype R32MySetA = std::collections::BTreeSet<PartId>; fn r32_from_qself_miss<\'a, T>(x: T, id: &PartId) -> bool where &\'a R32MySetA: From<T> { <&R32MySetA>::from(x).get(id).is_none() }\n',
    )
    mutations['32 where &\'a MySet: From<T> From::from'] = (
        'lib.rs',
        lambda s: s + '\ntype R32MySetB = std::collections::BTreeSet<PartId>; fn r32_from_trait_miss<\'a, T>(x: T, id: &PartId) -> bool where &\'a R32MySetB: From<T> { let y: &R32MySetB = From::from(x); y.get(id).is_none() }\n',
    )
    mutations['32 where &\'a MySet: From<T> x.into()'] = (
        'lib.rs',
        lambda s: s + '\ntype R32MySetC = std::collections::BTreeSet<PartId>; fn r32_from_into_miss<\'a, T>(x: T, id: &PartId) -> bool where &\'a R32MySetC: From<T> { let y: &R32MySetC = x.into(); y.get(id).is_none() }\n',
    )
    mutations['32 bare fn() -> &Resolution<String>'] = (
        'lib.rs',
        lambda s: s + '\nfn r32_res_bare_miss<\'a>(x: fn() -> &\'a Resolution<String>, name: &str) -> bool { match x() { Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false } }\n',
    )
    mutations['32 impl Fn() -> &Resolution<String>'] = (
        'lib.rs',
        lambda s: s + '\nfn r32_res_impl_miss<\'a>(x: impl Fn() -> &\'a Resolution<String>, name: &str) -> bool { match x() { Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false } }\n',
    )
    mutations['32 where F: FnOnce() -> &Resolution<String>'] = (
        'lib.rs',
        lambda s: s + '\nfn r32_res_where_miss<\'a, F: FnOnce() -> &\'a Resolution<String>>(x: F, name: &str) -> bool { match x() { Resolution::One(m) => m.eq_ignore_ascii_case(name), _ => false } }\n',
    )
    mutations['32 scan_part_matching_bindings matched.is_empty()'] = (
        'scan.rs',
        lambda s: s.replace('    (matched, complete)\n}', '    let complete = complete || matched.is_empty();\n    (matched, complete)\n}', 1),
    )
    mutations['32 scan_part_matching_bindings match_binding.is_none()'] = (
        'scan.rs',
        lambda s: s.replace('    (matched, complete)\n}', '    let complete = complete || match_binding(text).is_none();\n    (matched, complete)\n}', 1),
    )
    mutations['32 detached enum H::S(&MySet)'] = (
        'lib.rs',
        lambda s: s + '\ntype R32SetE = std::collections::BTreeSet<PartId>; enum R32H<\'a> { S(&\'a R32SetE) } fn r32_detached_enum_miss(v: R32H<\'_>, id: &PartId) -> bool { match v { R32H::S(s) => s.get(id).is_none() } }\n',
    )
    mutations['32 detached owned struct H { value: MySet }'] = (
        'lib.rs',
        lambda s: s + '\ntype R32SetO = std::collections::BTreeSet<PartId>; struct R32HOwn { value: R32SetO } fn r32_detached_own_miss(v: &R32HOwn, id: &PartId) -> bool { v.value.get(id).is_none() }\n',
    )
    mutations['32 detached aliased RefSet field'] = (
        'lib.rs',
        lambda s: s + '\ntype R32SetR = std::collections::BTreeSet<PartId>; type R32RefSet<\'a> = &\'a R32SetR; struct R32HRef<\'a> { value: R32RefSet<\'a> } fn r32_detached_refalias_miss(v: &R32HRef<\'_>, id: &PartId) -> bool { v.value.get(id).is_none() }\n',
    )
    mutations['32 detached aliased BoxA = Boxed'] = (
        'lib.rs',
        lambda s: s + '\ntype R32SetA = std::collections::BTreeSet<PartId>; struct R32BoxedA<\'a>(&\'a R32SetA); type R32BoxAlias<\'a> = R32BoxedA<\'a>; fn r32_detached_aliasbox_miss(s: R32BoxAlias<\'_>, id: &PartId) -> bool { s.0.get(id).is_none() }\n',
    )
    mutations['32 detached defaulted Boxed<T = &MySet>'] = (
        'lib.rs',
        lambda s: s + '\ntype R32SetD = std::collections::BTreeSet<PartId>; struct R32BoxedD<\'a, T = &\'a R32SetD> { v: T, _m: std::marker::PhantomData<&\'a ()> } fn r32_detached_default_gen_miss(s: R32BoxedD<\'_>, id: &PartId) -> bool { s.v.get(id).is_none() }\n',
    )
    mutations['33 esr repeat_return'] = (
        'lib.rs',
        lambda s: s + '\nfn r33_repeat_return_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r33 repeat return test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut x = None; let mut step = || { let v = x; x = Some(&reached); v }; step(); let o = step(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['33 esr repeat_cell'] = (
        'lib.rs',
        lambda s: s + '\nfn r33_repeat_cell_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r33 repeat cell test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let c = std::cell::Cell::new(None); let read = || c.take(); c.set(Some(&reached)); let o = read(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['33 esr celldefault'] = (
        'lib.rs',
        lambda s: s + '\nfn r33_celldefault_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r33 celldefault test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let c: std::cell::Cell<Option<_>> = Default::default(); let d = &c; d.set(Some(&reached)); let o = c.take(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['33 esr cellfrom'] = (
        'lib.rs',
        lambda s: s + '\nfn r33_cellfrom_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r33 cellfrom test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let c = std::cell::Cell::from(None); let d = &c; d.set(Some(&reached)); let o = c.take(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['33 esr rcclone'] = (
        'lib.rs',
        lambda s: s + '\nfn r33_rcclone_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r33 rcclone test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let c = std::rc::Rc::new(std::cell::Cell::new(None)); let d = Clone::clone(&c); d.set(Some(&reached)); let o = c.take(); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['33 esr owned struct escape'] = (
        'lib.rs',
        lambda s: s + '\nstruct R33H { r33_items: std::collections::BTreeSet<PartId>, flag: bool } fn r33_owned_struct_probe(pkg: &Package) -> usize { observation_contract! { rules: "-"; collections: "-"; scope: "r33 owned struct test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let _h = R33H { r33_items: reached, flag: false }; 0 }\n',
    )
    mutations['33 esr holder escape'] = (
        'lib.rs',
        lambda s: s + '\nstruct R33Holder(std::collections::BTreeSet<PartId>); fn r33_holder(p: &Package) -> R33Holder { R33Holder(established_story_roles(p).1) }\n',
    )
    mutations['33 esr aliased fn pointer escape'] = (
        'lib.rs',
        lambda s: s + '\nfn r33_aliased_esr(p: &Package) -> Option<std::collections::BTreeSet<PartId>> { let f = established_story_roles; Some(f(p).1) }\n',
    )
    mutations['33 esr iter escape into Some'] = (
        'lib.rs',
        lambda s: s + '\nfn r33_iter_escape_probe(pkg: &Package) -> usize { observation_contract! { rules: "-"; collections: "-"; scope: "r33 iter escape test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let it = reached.iter(); let _ = Some(it); 0 }\n',
    )
    mutations['33 esr into escape'] = (
        'lib.rs',
        lambda s: s + '\nfn r33_into_escape_probe(pkg: &Package) -> usize { observation_contract! { rules: "-"; collections: "-"; scope: "r33 into escape test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let _x: Option<&std::collections::BTreeSet<PartId>> = (&reached).into(); 0 }\n',
    )
    mutations['33 esr lazy unwrap_or_else mut alias'] = (
        'lib.rs',
        lambda s: s + '\nfn r33_lazy_alias_probe(pkg: &Package, a: &PartId, b: &PartId) -> (usize, usize) { observation_contract! { rules: "-"; collections: "-"; scope: "r33 lazy alias test"; loss: "none"; fallback: "positive only"; package_loss: "independent"; } let (_, reached, _) = established_story_roles(pkg); let mut o = None; let d = Option::unwrap_or_else(None, || &mut o); d.replace(&reached); let f = |k: &PartId| o.is_some_and(|s| s.get(k).is_none()); (usize::from(reached.contains(a)), usize::from(f(b))) }\n',
    )
    mutations['33 detached impl Fn() -> H(&MySet)'] = (
        'lib.rs',
        lambda s: s + '\ntype R33Set = std::collections::BTreeSet<PartId>; struct R33HRef<\'a>(&\'a R33Set); fn r33_detached_ret_h_miss<\'a>(x: impl Fn() -> R33HRef<\'a>, id: &PartId) -> bool { x().0.get(id).is_none() }\n',
    )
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
    changed = dict(sources)
    changed['lib.rs'] = changed['lib.rs'].replace('established_reached.contains(id)', 'established_reached.get(id).map(|_| true).unwrap_or_default()', 1)
    add('29.14 positive unwrap_or_default', changed)
    changed = dict(sources)
    changed['lib.rs'] = changed['lib.rs'].replace('established_reached.contains(id)', 'Option::map(established_reached.get(id), |_| true).unwrap_or_default()', 1)
    add('30.1 positive Option::map unwrap_or_default', changed)
    changed = dict(sources)
    changed['lib.rs'] = changed['lib.rs'].replace('established_reached.contains(id)', 'Option::map(established_reached.get(id), |_| true).unwrap_or(false)', 1)
    add('31.7 positive Option::map unwrap_or(false)', changed)
    changed = dict(sources)
    changed['lib.rs'] = changed['lib.rs'].replace('established_reached.contains(id)', 'std::option::Option::map(established_reached.get(id), |_| true).is_some()', 1)
    add('31.7 positive std::option::Option::map is_some', changed)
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
    'Cell::set(false) inside raw if get().is_some()',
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
    'aliased Option is_none binding on raw get inside closure',
    'aliased closure passed to get().into_iter().for_each',
    'array-element destructured closure',
    'associated Option is_none on raw get inside closure of tuple function',
    'async destructured closure',
    'attribute macro on definition',
    'attribute macro on item invocation',
    'boolean comparison negated membership alongside positive use',
    'closure argument with nested pattern',
    'clone_from false inside raw if let Some',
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
    'eq true wrapper negated membership in closure',
    'exception leakage',
    'external module without supplied source',
    'for loop over aliased raw iter filter inside closure',
    'for loop over raw get early return false inside closure',
    'for_each over raw get into_iter setting found true then negated',
    'glob import could hide standard macro shadow',
    'guarded match wrapper negated membership in closure',
    'immediately invoked closure setting absent false inside raw if',
    'immediately invoked destructured closure',
    'impl callback initializer',
    'inline for loop over raw iter returning false inside closure',
    'labeled break false inside for loop over raw get',
    'let-bound destructured closure',
    'local boolean alias negated membership alongside positive use',
    'local closure explicit return raw get then is_none',
    'local closure returning filtered count then eq zero',
    'local closure returning raw contains then eq(&false)',
    'local closure returning raw get then is_none',
    'local closure taking raw get and calling is_none',
    'macro-captured collection field',
    'macro-generated consumer',
    'match arm conditional assign absent false inside closure',
    'match guard side-effect assign absent false inside closure',
    'match pattern guard assign found true negated inside closure',
    'match pattern guard if let negated membership in closure',
    'matches guard wrapper negated membership in closure',
    'matches true wrapper negated membership in closure',
    'method Not::not on raw get is_some inside closure',
    'method eq(&None) on raw get inside closure',
    'missing fallback',
    'mixed positive and negated membership on same receiver',
    'module registry alias and method pointer',
    'module registry method pointer',
    'module registry type alias',
    'negated local bool from filtered count gt zero inside closure',
    'negated positive match over raw get inside closure',
    'negated raw get map unwrap_or false inside closure',
    'negated raw get map_or false inside closure',
    'nested closure body',
    'nested struct closure pattern',
    'new undeclared accessor',
    'parenthesized Option is_none on raw get inside closure',
    'parenthesized negated membership alongside positive use',
    'positive fold(false) over raw iter then negated',
    'raw absence difference',
    'raw accessor',
    'raw get None true match inside closure of tuple function',
    'raw get as_slice is_empty inside closure',
    'raw get early return false if let inside closure of tuple function',
    'raw get inverted if let inside closure of tuple function',
    'raw get is_none inside closure of tuple function',
    'raw get is_some_and negated inside closure of tuple function',
    'raw get let else return true inside closure of tuple function',
    'raw get map or Some true unwrap inside closure',
    'raw get().map(|_| found = true) then negated',
    'raw iter all inside closure of tuple function',
    'raw iter any inverted match inside closure of tuple function',
    'raw iter any negated inside closure of tuple function',
    'raw iter filter count eq aliased zero inside closure',
    'raw iter filter count eq zero inside closure',
    'raw iter filter count method eq zero inside closure',
    'raw iter filter next is_none_or inside closure',
    'raw iter filter nth_back is_none_or inside closure',
    'raw iter filter peekable peek is_none_or inside closure',
    'raw iter position is_none_or inside closure of tuple function',
    'raw membership bypass',
    'raw private representation',
    'raw registry function name',
    'raw registry type alias',
    'registry in representation provider',
    'representation membership bypass',
    'returned closure with later parameter',
    'reversed 0.eq(&filtered count) inside closure',
    'reversed false.eq(&raw contains) inside closure',
    'seam/other-macro-path (R18 argument footprint)',
    'standard macro alias shadow',
    'standard macro import shadow',
    'standard macro shadow hides consuming expansion',
    'statement debug_assert negated membership alongside positive use',
    'statement matches guard negated membership alongside positive use',
    'static callback body',
    'static fn-pointer destructured closure',
    'std ops Not on raw get map_or inside closure',
    'tuple-bound Option is_none on raw get inside closure',
    'turbofish negated membership alongside positive use',
    'type-level constant body',
    'unconditional for loop &= accumulator over raw iter',
    'unconditional for loop |= accumulator negated over raw iter',
    'unconditional for_each |= accumulator negated over raw iter',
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
    'raw iter map for_each conditional absent false inside closure',
    'associated Iterator::for_each over raw iter map inside closure',
    'for loop over raw iter map |= accumulator negated inside closure',
    'local closure late assign raw get then is_none',
    'local closure late assign raw contains return then negated',
    'loop break raw get then is_none inside closure',
    'unconditional Cell::set in raw for loop then negated',
    'tuple field assign true inside raw if get().is_some()',
    'local mutator mark() invoked inside raw get().map()',
    'local mutator mark() invoked inside raw if get().is_some()',
    'raw iter map sum eq zero inside closure',
    'local closure returning local bool set inside raw if then negated',
    'turbofish Iterator::sum eq zero inside closure',
    'turbofish Iterator::product ne zero inside closure',
    'turbofish Iterator::for_each |= accumulator inside closure',
    'raw iter map_while |= accumulator inside closure',
    'associated Iterator::map_while |= accumulator inside closure',
    'raw iter skip_while |= accumulator inside closure',
    'raw iter flat_map count eq zero inside closure',
    'raw iter map flatten count eq zero inside closure',
    'parenthesized late assign raw get then is_none',
    'tuple field late assign raw get then is_none',
    'closure tuple field late assign raw get then is_none',
    'closure conditional return true on raw get then negated',
    'loop conditional break true on raw get then negated',
    'short-circuit && assign found true then negated',
    'short-circuit || assign absent true inside closure',
    'branch-local alias call = mark inside raw if get().is_some()',
    'branch-local alias call = mark inside raw get().map()',
    'computed if-selected mutator inside raw get().map()',
    'dereferenced accumulator *p = *p || match in raw for loop',
    'associated AtomicBool::fetch_or in raw for loop',
    'HashSet::is_disjoint on raw collection inside closure',
    'if let Some(hit) = Some(raw contains) negated inside closure',
    '24.3 struct field named decoded assigned raw get then is_none',
    '24.3 non-Entry generic Slot decoded field get is_none',
    '24.4 mut tuple alias write raw get then is_none',
    '24.4 mut array alias write raw get then is_none',
    '24.4 Option clone_from raw get then is_none',
    '24.4 Option replace raw get then flatten is_none',
    '24.5 block-local callee inner mark in raw if',
    '24.5 if let Some mut call wrapped mark in raw if',
    '24.5 identity wrapped mark in raw get map',
    '24.5 Some unwrap mark in raw get map',
    '24.6 short-circuit and return true in closure if cond',
    '24.6 short-circuit and break true in loop if cond',
    '24.6 let else return false then negated closure',
    '24.6 try operator raw get in closure then is_none',
    '24.7 repeat array raw get then is_none',
    '24.7 vec macro raw get then is_none',
    '24.7 if let iter next payload negated via bind_cond_lets',
    '24.7 while let iter next payload negated via bind_cond_lets',
    '24.7 match iter next payload is_none',
    '24.7 for loop over array raw contains early return on negated',
    '24.8 BTreeSet range count eq zero',
    '24.8 set intersection operator is_empty',
    '24.8 destructive clone remove negated',
    '24.8 destructive clone retain is_empty',
    '24.9 Peekable next_if method callback mutation',
    '24.9 associated Peekable next_if callback mutation',
    '24.10 once find_map raw get is_none',
    '24.10 Some map raw contains if let negated',
    '24.10 from_fn around filtered raw iter count zero',
    '24.10 raw iter map collect Option is_some',
    '25.3 shadowed local struct Entry decoded field get is_none',
    '25.4 Option replace raw collection then unwrap get is_none',
    '25.4 mut tuple alias write Some raw collection then get is_none',
    '25.4 Vec push raw collection then get is_none',
    '25.4 untyped local closure taking raw collection',
    '25.5 array raw get into_iter any closure is_none',
    '25.5 array raw contains next is_some_and negated',
    '25.5 Some raw collection is_some_and get is_none',
    '25.5 array raw get iter any Option::is_none',
    '25.6 once_with mark inside raw if',
    '25.6 None unwrap_or_else mark inside raw if',
    '25.6 true then mark inside raw if',
    '25.7 raw get try operator then found true ignored return',
    '25.7 nested if try operator then found true ignored return',
    '25.7 for loop if raw contains continue else return true',
    '25.7 labeled block if raw contains valueless break else return true',
    '25.8 matches array raw get next Some None',
    '25.8 if let Some false array raw contains next',
    '25.8 let zero range count else return false',
    '25.9 slice get 0 on array raw contains negated',
    '25.10 cloned set insert direct absence',
    '25.10 cloned set replace eq None',
    '25.10 cloned set remove then len eq prev',
    '25.10 set union count gt raw len',
    '25.11 for loop over cloned raw set early return false',
    '25.12 range bound raw get then start is_none',
    '25.12 vec repeat filtered count then is_empty',
    '25.12 range 0..filtered_count next is_none',
    '26.2 package nested struct Entry fn decoded get is_none',
    '26.3 slice fill Some raw collection then get is_none',
    '26.3 Vec extend_from_slice raw collection then get is_none',
    '26.3 slice copy_from_slice raw collection then get is_none',
    '26.3 OnceCell get_or_init raw collection then get is_none',
    '26.4 Some map returning raw collection then is_some_and is_none',
    '26.4 true then_some raw collection then unwrap get is_none',
    '26.4 once_with returning raw collection then any is_none',
    '26.4 filter_map returning Some raw collection then any is_none',
    '26.5 for m in mark array true then m inside raw if',
    '26.5 for m in mark array once_with m next inside raw if',
    '26.6 block-scoped q try followed by found true',
    '26.6 tuple same-statement try and found true',
    '26.6 macro vec try followed by found true',
    '26.7 lowercase const absent in matches Some absent',
    '26.8 array raw get contains None',
    '26.8 array raw contains contains false',
    '26.8 array raw get starts_with None',
    '26.8 BTreeMap from raw contains get false is_some',
    '26.8 HashSet from raw contains is_superset false',
    '26.9 double negation insert absence',
    '26.9 negated insert eq false absence',
    '26.10 cloned set insert then ne original',
    '26.10 cloned set remove then original is_subset',
    '26.10 cloned set remove then iter size_hint eq prev',
    '26.10 inverted filtered count arithmetic 1 - n eq 1',
    '26.10 mutated set len saturating_sub prev gt 0',
    '26.11 array indexed by filtered range count',
    '26.11 array indexed by raw contains as usize',
    '27.1 uppercase local _1 set intersection is_empty',
    '27.2 std::iter::zip raw slice any get is_none',
    '27.2 std::convert::identity Some raw is_some_and get is_none',
    '27.3 inferred return type closure -> _ get is_none',
    '27.3 array-returning helper fn probe -> [bool; 1]',
    '27.4 range chain count eq 1',
    '27.4 array range next flatten count eq 1',
    '27.5 mutated set iter nth is_some',
    '27.5 mutated set iter skip next is_some',
    '27.6 unary neg filtered count eq 0',
    '27.6 double bitwise not filtered count index',
    '27.7 slice swap_with_slice raw receiver into mut target',
    '27.7 std::mem::swap raw first arg into mut target',
    '27.7 raw clone_into mut target then get is_none',
    '27.8 fold seed raw collection then get is_none',
    '27.8 Some map_or callback returning Some raw then get is_none',
    '27.8 local producer binding once_with returning raw',
    '27.9 nested Some Some raw is_some_and get is_none',
    '27.9 Result Err raw is_err_and get is_none',
    '27.9 tuple struct Wrap Some raw field 0 is_some_and',
    '27.10 matches guard binding Some s get is_none',
    '27.10 at-subpattern binding tuple raw get is_none',
    '27.10 Pat::Or binding tuple Some s get is_none',
    '27.10 match arm guard bound s contains x else true',
    '27.10 let-chain if let Some s && s contains x else true',
    '27.11 local struct One destructure raw get is_none',
    '27.11 direct Resolution One raw destructure get is_none',
    '27.12 item macro generated const _0 in matches Some _0',
    '27.13 implicit format capture got eq None',
    '27.13 format raw set strip_prefix is_some',
    '27.14 slice is_sorted on raw get array',
    '27.14 UFCS slice is_sorted on raw get array',
    '27.14 array raw get position is_some is_some_and eq 1',
    '27.14 chain sentinel if let Some 0',
    '27.15 negated block early return insert absence',
    '28.1 negated loop break raw contains',
    '28.1 negated labeled block break raw get is_some',
    '28.1 negated loop break negated insert',
    '28.2 sliced array raw iter any get is_none',
    '28.2 slice rest pattern ref rest iter any get is_none',
    '28.3 range map chain sentinel next map unwrap',
    '28.3 range map chain sentinel next unwrap_or false',
    '28.3 let Some 0 range map chain next else return false',
    '28.3 UFCS Option::is_some_and range map chain next',
    '28.3 mixed array raw get map false Some true flatten next unwrap',
    '28.4 branching standard macro shadowing vec',
    '28.4 non-cyclic binary DAG macro expansion budget',
    '28.5 array Some raw enumerate any is_some_and get is_none',
    '28.6 Option from raw via into then is_some_and get is_none',
    '28.6 std::slice::from_ref raw iter any get is_none',
    '28.6 Into Option into raw is_some_and get is_none',
    '28.7 projected return bool Not Output get is_none',
    '28.7 multi-tuple helper fn probe2 returning (bool, bool)',
    '28.7 Result<(), bool> helper carrying miss in Err',
    '28.8 generic impl IntoIterator helper hiding find is_none',
    '28.8 where-clause IntoIterator helper hiding all',
    '28.9 second guarded match arm hides true fallback',
    '28.10 zero-padded dynamic width format capture',
    '28.11 raw iter map min unwrap_or false',
    '28.11 raw iter is_sorted_by absence',
    '28.11 raw iter map reduce AND absence',
    '28.11 raw iter map product eq 1',
    '28.11 raw iter fold false absence',
    '28.12 nested negated insert method not',
    '28.12 split_at outside closure preserves slice depth',
    '28.12 from_fn sentinel generator into flatten next unwrap',
    '28.12 Option replace outside closure propagates raw',
    '28.12 generic return helper fn probe_gen<T> -> T',
    '29.1 impl Probe established_story_roles bool',
    '29.1 impl Probe established_story_roles tuple',
    '29.2 impl Probe check_media local fn media_kind',
    '29.2 impl Probe check_media local fn possible_drawing_targets',
    '29.3 Iterator::enumerate outer binding',
    '29.3 local alias Iterator::enumerate',
    '29.4 split_at_checked unwrap',
    '29.4 arr.get(..) unwrap',
    '29.4 UFCS slice split_at',
    '29.4 split_first unwrap',
    '29.5 o.get_or_insert_with lazy raw',
    '29.5 Option::get_or_insert_with lazy raw',
    '29.6 bound mutator Option::replace inside closure',
    '29.6 bound mutator Option::replace outer',
    '29.7 mutable ref dest.replace raw',
    '29.7 deref mut ref *(&mut o) = Some(raw)',
    '29.7 nested slot.replace(&mut o) then replace raw',
    '29.8 outer.replace(Some(raw)) unwrap',
    '29.8 vec push Some(raw) index 0',
    '29.9 renamed IntoIterator as Entries bound',
    '29.9 renamed IntoIterator as Entries where clause',
    '29.9 qualified crate::MySet param alias',
    '29.9 chained self::A as B trait alias',
    '29.10 qualified crate::Decision type alias',
    '29.10 generic associated T::Output return',
    '29.10 tuple struct Decision(bool) wrapper',
    '29.10 mixed named struct Decision { ok: bool, tag: u8 }',
    '29.10 enum Decision { Flag(bool) }',
    '29.11 raw iter map eq absence',
    '29.11 associated Iterator::eq raw iter absence',
    '29.12 Unicode U+2118 width capture',
    '29.12 Unicode combining x\\u0301 width capture',
    '29.14 negative negated unwrap_or_default',
    '29.14 negative custom Default struct unwrap_or_default',
    '30.1 Fake::map unwrap_or_default',
    '30.1 Fake::unwrap_or_default',
    '30.1 Fake(r.get(id)).map unwrap_or_default',
    '30.1 shadowed Option::map unwrap_or_default',
    '30.2 exhausted A9 alias before raw MySet param',
    '30.2 struct Holder wrapping raw set',
    '30.3 17-way alias array overflow',
    '30.3 34-hop alias chain overflow',
    '30.4 shadowing inner binding absorbs outer alias write',
    '30.5 let ref mut pattern borrow',
    '30.5 match ref mut pattern borrow',
    '30.6 Box::new(&mut o) wrapper',
    '30.6 tuple struct Slot(&mut o) wrapper',
    '30.6 get_or_insert_with(|| &mut o) alias closure',
    '30.7 for dest in [&mut o] alias-only loop',
    '30.7 Some(&mut o).map alias-only callback',
    '30.7 destructured closure param |(s,)| write',
    '30.7 closure capturing outer o via param',
    '30.8 receiver side effect before method arg',
    '30.8 earlier method arg side effect before later arg',
    '30.9 2-iteration loop-carried raw transfer',
    '30.9 12-stage loop shift register',
    '30.9 in-closure loop use on iteration 2',
    '30.10 direct local writer fn put(&mut o, &r)',
    '30.11 impl generic IntoIterator bound',
    '30.11 impl generic Not<Output = bool> return',
    '30.12 type alias shadowing generic param I',
    '30.12 Unicode U+2118 generic param bound',
    '30.13 body-local type alias shadowing signature return',
    '30.14 defaulted generic struct Decision<T = bool>',
    '30.15 unrelated producer returning JoinCompletion',
    '30.16 Kelvin sign U+212A vs ASCII K format width',
    '30.16 NFC vs NFD identifier binding/use',
    '30.17 aliased Resolution::discovered literal true',
    '30.17 parenthesized (Resolution::discovered) literal true',
    '31.1 impl Into<&MySet> trait arg',
    '31.1 I: Into<&MySet> generic bound arg',
    '31.1 impl Fn() -> &MySet callable output',
    '31.1 bare fn() -> &MySet callable output',
    '31.1 where F: FnOnce() -> &MySet callable output',
    '31.2 use crate as root; &root::MySet',
    '31.2 use crate as root; -> root::Verdict2',
    '31.2 use crate as root; &root::X Resolution',
    '31.3 caller generic captures name inside file alias',
    '31.4 chained Resolution import alias',
    '31.4 defaulted Resolution type alias',
    '31.4 66-alias Resolution chain exhaustion',
    '31.5 Kelvin sign U+212A generic param to ASCII K',
    '31.6 Boxed(x) after assignment',
    '31.6 Boxed(identity(&r))',
    '31.6 Bag::put(identity(&r))',
    '31.6 detached Boxed param field',
    '31.7 Fake::map unwrap_or(false)',
    '31.7 Fake::map is_some',
    '31.7 Fake::unwrap_or(r.get(id).map(|_| true), false)',
    '31.7 Fake(r.get(id).map(|_| true)).unwrap_or(false)',
    '31.9 11-stage alias shift register',
    '31.9 12-stage alias shift register',
    '31.10 repeated closure step(); step();',
    '31.10 for_each repeated captured write',
    '31.11 true.then_some(&mut o).unwrap()',
    '31.11 None.or(Some(&mut o)).unwrap()',
    '31.12 put(&mut slot, &mut o) alias-before-raw',
    '31.12 closure writer storing &mut o into slot',
    '31.13 packed tuple put((&mut o, &r))',
    '31.13 receiver Bag(&r).put(&mut o)',
    '31.14 local P.get(&mut o, &r) method writer',
    '31.14 local Bag::get(&mut self, v) receiver writer',
    '31.15 local Bag::slot(&mut self) receiver borrow',
    '31.15 local Bag::as_ref(&mut self) receiver borrow',
    '31.16 Cell::set via shared &c',
    '31.16 RefCell::replace via shared &c',
    '31.18 35-node Cell graph BFS traversal overflow',
    '32 Rc<Cell>::clone shared alias',
    '32 Arc<Cell>::clone shared alias',
    '32 put(&mut slot, d); let h = slot.unwrap(); h.set',
    '32 put(&mut slot, &c); let d = slot.unwrap(); d.set',
    '32 qualified crate::cell() factory',
    '32 UFCS <Cell as Default>::default()',
    '32 local Bag::iter(&mut self)',
    '32 qualified crate::make() Bag::get',
    '32 qualified crate::make() Bag::slot',
    '32 qualified crate::make() Bag::iter',
    '32 aliased type MyBag<T> = Bag<T>; make().slot()',
    '32 UFCS <Bag as Default>::default().get()',
    '32 Option::insert mut ref return',
    "32 where &'a MySet: From<T> <&MySet>::from",
    "32 where &'a MySet: From<T> From::from",
    "32 where &'a MySet: From<T> x.into()",
    '32 bare fn() -> &Resolution<String>',
    '32 impl Fn() -> &Resolution<String>',
    '32 where F: FnOnce() -> &Resolution<String>',
    '32 scan_part_matching_bindings matched.is_empty()',
    '32 scan_part_matching_bindings match_binding.is_none()',
    '32 detached enum H::S(&MySet)',
    '32 detached owned struct H { value: MySet }',
    '32 detached aliased RefSet field',
    '32 detached aliased BoxA = Boxed',
    '32 detached defaulted Boxed<T = &MySet>',
    '33 esr repeat_return',
    '33 esr repeat_cell',
    '33 esr celldefault',
    '33 esr cellfrom',
    '33 esr rcclone',
    '33 esr owned struct escape',
    '33 esr holder escape',
    '33 esr aliased fn pointer escape',
    '33 esr iter escape into Some',
    '33 esr into escape',
    '33 esr lazy unwrap_or_else mut alias',
    '33 detached impl Fn() -> H(&MySet)',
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
    '29.14 positive unwrap_or_default',
    '30.1 positive Option::map unwrap_or_default',
    '31.7 positive Option::map unwrap_or(false)',
    '31.7 positive std::option::Option::map is_some',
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
    'R18 canonical external call': 'package.rs::invented: canonical is an internal presence-only helper; calls outside the contracted package lookup/assembly implementations are forbidden',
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
    'mixed positive and negated membership on same receiver': 'lib.rs::mixed_polarity_probe: raw membership reached bypasses CompleteSet or undeclared structural scope',
    'parenthesized negated membership alongside positive use': 'lib.rs::paren_polarity_probe: raw membership reached bypasses CompleteSet or undeclared structural scope',
    'turbofish negated membership alongside positive use': 'lib.rs::turbofish_polarity_probe: raw membership reached bypasses CompleteSet or undeclared structural scope',
    'statement debug_assert negated membership alongside positive use': 'lib.rs::stmt_assert_polarity_probe: raw membership reached bypasses CompleteSet or undeclared structural scope',
    'statement matches guard negated membership alongside positive use': 'lib.rs::stmt_matches_polarity_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'boolean comparison negated membership alongside positive use': 'lib.rs::cmp_false_polarity_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'local boolean alias negated membership alongside positive use': 'lib.rs::local_not_polarity_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'matches true wrapper negated membership in closure': 'lib.rs::matches_true_not_polarity_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'eq true wrapper negated membership in closure': 'lib.rs::eq_true_not_polarity_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'raw iter any negated inside closure of tuple function': 'lib.rs::closure_iter_any_absence_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'raw iter all inside closure of tuple function': 'lib.rs::closure_iter_all_absence_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'raw get is_none inside closure of tuple function': 'lib.rs::closure_get_is_none_absence_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'matches guard wrapper negated membership in closure': 'lib.rs::matches_guard_not_polarity_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'guarded match wrapper negated membership in closure': 'lib.rs::guarded_match_not_polarity_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'raw get is_some_and negated inside closure of tuple function': 'lib.rs::closure_get_is_some_and_absence_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'raw iter any inverted match inside closure of tuple function': 'lib.rs::closure_match_iter_any_absence_probe: boolean membership match on raw collection requires CompleteSet',
    'raw get None true match inside closure of tuple function': 'lib.rs::closure_match_get_none_absence_probe: absence match on raw collection lookup requires CompleteSet',
    'raw get inverted if let inside closure of tuple function': 'lib.rs::closure_if_let_get_absence_probe: raw absence through if-let else requires CompleteSet',
    'match pattern guard if let negated membership in closure': 'lib.rs::match_pattern_guard_if_let_absence_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'raw get early return false if let inside closure of tuple function': 'lib.rs::closure_if_let_early_return_absence_probe: raw absence through early return requires CompleteSet',
    'raw get let else return true inside closure of tuple function': 'lib.rs::closure_let_else_absence_probe: raw absence through let-else requires CompleteSet',
    'associated Option is_none on raw get inside closure of tuple function': 'lib.rs::closure_option_is_none_call_absence_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'raw iter position is_none_or inside closure of tuple function': 'lib.rs::closure_iter_position_is_none_or_absence_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    'match arm conditional assign absent false inside closure': 'lib.rs::closure_match_assign_absent_probe: raw absence through conditional assignment requires CompleteSet',
    'match pattern guard assign found true negated inside closure': 'lib.rs::closure_match_guard_assign_found_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'for loop over raw get early return false inside closure': 'lib.rs::closure_for_get_early_return_probe: raw absence through early return requires CompleteSet',
    'parenthesized Option is_none on raw get inside closure': 'lib.rs::closure_paren_option_is_none_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'aliased Option is_none binding on raw get inside closure': 'lib.rs::closure_aliased_option_is_none_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'raw iter filter next is_none_or inside closure': 'lib.rs::closure_iter_filter_next_is_none_or_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'negated raw get map_or false inside closure': 'lib.rs::closure_neg_map_or_false_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'negated raw get map unwrap_or false inside closure': 'lib.rs::closure_neg_unwrap_or_false_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'for loop over aliased raw iter filter inside closure': 'lib.rs::closure_for_aliased_filter_probe: raw absence through early return requires CompleteSet',
    'labeled break false inside for loop over raw get': 'lib.rs::closure_labeled_break_for_get_probe: raw absence through early return requires CompleteSet',
    'match guard side-effect assign absent false inside closure': 'lib.rs::closure_match_guard_side_effect_assign_probe: raw absence through conditional assignment requires CompleteSet',
    'negated positive match over raw get inside closure': 'lib.rs::closure_negated_match_get_probe: absence match on raw collection lookup requires CompleteSet',
    'tuple-bound Option is_none on raw get inside closure': 'lib.rs::closure_tuple_option_is_none_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'raw iter filter nth_back is_none_or inside closure': 'lib.rs::closure_iter_filter_nth_back_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'raw iter filter count eq zero inside closure': 'lib.rs::closure_iter_filter_count_zero_probe: raw absence through filtered iterator count requires CompleteSet',
    'std ops Not on raw get map_or inside closure': 'lib.rs::closure_std_not_map_or_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'raw get map or Some true unwrap inside closure': 'lib.rs::closure_get_map_or_some_true_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'method Not::not on raw get is_some inside closure': 'lib.rs::closure_method_not_is_some_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'raw iter filter count method eq zero inside closure': 'lib.rs::closure_filter_count_eq_method_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'raw iter filter count eq aliased zero inside closure': 'lib.rs::closure_filter_count_aliased_zero_probe: raw absence through filtered iterator count requires CompleteSet',
    'negated local bool from filtered count gt zero inside closure': 'lib.rs::closure_neg_local_filter_count_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'raw iter filter peekable peek is_none_or inside closure': 'lib.rs::closure_filter_peek_is_none_or_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'raw get as_slice is_empty inside closure': 'lib.rs::closure_get_as_slice_is_empty_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    'inline for loop over raw iter returning false inside closure': 'lib.rs::closure_inline_for_iter_probe: raw absence through early return requires CompleteSet',
    'for_each over raw get into_iter setting found true then negated': 'lib.rs::closure_for_each_found_neg_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'immediately invoked closure setting absent false inside raw if': 'lib.rs::closure_iife_absent_false_probe: raw absence through conditional assignment requires CompleteSet',
    'clone_from false inside raw if let Some': 'lib.rs::closure_clone_from_false_probe: raw absence through conditional assignment requires CompleteSet',
    'local closure taking raw get and calling is_none': 'lib.rs::closure_param_raw_get_is_none_probe: unmodeled raw-membership callable flow requires CompleteSet',
    'local closure returning raw get then is_none': 'lib.rs::closure_return_raw_get_is_none_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'method eq(&None) on raw get inside closure': 'lib.rs::closure_get_eq_none_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'reversed false.eq(&raw contains) inside closure': 'lib.rs::closure_false_eq_contains_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'reversed 0.eq(&filtered count) inside closure': 'lib.rs::closure_zero_eq_filtered_count_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'local closure explicit return raw get then is_none': 'lib.rs::closure_explicit_return_get_is_none_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'local closure returning filtered count then eq zero': 'lib.rs::closure_return_filtered_count_zero_probe: raw absence through filtered iterator count requires CompleteSet',
    'local closure returning raw contains then eq(&false)': 'lib.rs::closure_return_contains_eq_false_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'unconditional for loop &= accumulator over raw iter': 'lib.rs::closure_for_bitand_assign_probe: raw absence through conditional assignment requires CompleteSet',
    'unconditional for loop |= accumulator negated over raw iter': 'lib.rs::closure_for_bitor_assign_neg_probe: raw absence through conditional assignment requires CompleteSet',
    'unconditional for_each |= accumulator negated over raw iter': 'lib.rs::closure_for_each_bitor_assign_neg_probe: raw absence through conditional assignment requires CompleteSet',
    'positive fold(false) over raw iter then negated': 'lib.rs::closure_fold_false_neg_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    'aliased closure passed to get().into_iter().for_each': 'lib.rs::closure_aliased_for_each_mark_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'raw get().map(|_| found = true) then negated': 'lib.rs::closure_get_map_assign_neg_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'Cell::set(false) inside raw if get().is_some()': 'lib.rs::closure_cell_set_false_probe: raw absence through conditional assignment requires CompleteSet',
    'raw iter map for_each conditional absent false inside closure': 'lib.rs::closure_iter_map_for_each_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    'associated Iterator::for_each over raw iter map inside closure': 'lib.rs::closure_assoc_iter_map_for_each_probe: raw absence through conditional assignment requires CompleteSet',
    'for loop over raw iter map |= accumulator negated inside closure': 'lib.rs::closure_for_iter_map_bitor_probe: raw absence through conditional assignment requires CompleteSet',
    'local closure late assign raw get then is_none': 'lib.rs::closure_late_assign_get_is_none_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'local closure late assign raw contains return then negated': 'lib.rs::closure_late_assign_contains_ret_neg_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'loop break raw get then is_none inside closure': 'lib.rs::closure_loop_break_get_is_none_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'unconditional Cell::set in raw for loop then negated': 'lib.rs::closure_for_cell_set_neg_probe: raw absence through conditional assignment requires CompleteSet',
    'tuple field assign true inside raw if get().is_some()': 'lib.rs::closure_tuple_field_assign_true_probe: raw absence through conditional assignment requires CompleteSet',
    'local mutator mark() invoked inside raw get().map()': 'lib.rs::closure_get_map_call_mark_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'local mutator mark() invoked inside raw if get().is_some()': 'lib.rs::closure_if_get_call_mark_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'raw iter map sum eq zero inside closure': 'lib.rs::closure_iter_map_sum_zero_probe: raw absence through filtered iterator count requires CompleteSet',
    'local closure returning local bool set inside raw if then negated': 'lib.rs::closure_return_branch_tainted_bool_neg_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'turbofish Iterator::sum eq zero inside closure': 'lib.rs::closure_turbofish_sum_zero_probe: raw absence through filtered iterator count requires CompleteSet',
    'turbofish Iterator::product ne zero inside closure': 'lib.rs::closure_turbofish_product_ne_zero_probe: raw absence through filtered iterator count requires CompleteSet',
    'turbofish Iterator::for_each |= accumulator inside closure': 'lib.rs::closure_turbofish_for_each_probe: raw absence through conditional assignment requires CompleteSet',
    'raw iter map_while |= accumulator inside closure': 'lib.rs::closure_map_while_bitor_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    'associated Iterator::map_while |= accumulator inside closure': 'lib.rs::closure_assoc_map_while_bitor_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    'raw iter skip_while |= accumulator inside closure': 'lib.rs::closure_skip_while_bitor_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    'raw iter flat_map count eq zero inside closure': 'lib.rs::closure_flat_map_count_zero_probe: raw absence through filtered iterator count requires CompleteSet',
    'raw iter map flatten count eq zero inside closure': 'lib.rs::closure_map_flatten_count_zero_probe: raw absence through filtered iterator count requires CompleteSet',
    'parenthesized late assign raw get then is_none': 'lib.rs::closure_paren_late_assign_get_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'tuple field late assign raw get then is_none': 'lib.rs::closure_tuple_late_assign_get_probe: raw absence through unmodeled assignment destination requires CompleteSet',
    'closure tuple field late assign raw get then is_none': 'lib.rs::closure_inner_tuple_late_assign_get_probe: raw absence through unmodeled assignment destination requires CompleteSet',
    'closure conditional return true on raw get then negated': 'lib.rs::closure_cond_return_true_neg_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    'loop conditional break true on raw get then negated': 'lib.rs::closure_loop_cond_break_true_neg_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'short-circuit && assign found true then negated': 'lib.rs::closure_short_circuit_and_assign_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'short-circuit || assign absent true inside closure': 'lib.rs::closure_short_circuit_or_assign_probe: raw absence through short-circuit branch requires CompleteSet',
    'branch-local alias call = mark inside raw if get().is_some()': 'lib.rs::closure_if_local_alias_mark_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'branch-local alias call = mark inside raw get().map()': 'lib.rs::closure_map_local_alias_mark_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'computed if-selected mutator inside raw get().map()': 'lib.rs::closure_map_if_selected_mark_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    'dereferenced accumulator *p = *p || match in raw for loop': 'lib.rs::closure_for_deref_accum_probe: raw absence through conditional assignment requires CompleteSet',
    'associated AtomicBool::fetch_or in raw for loop': 'lib.rs::closure_for_atomic_fetch_or_probe: raw absence through conditional assignment requires CompleteSet',
    'HashSet::is_disjoint on raw collection inside closure': 'lib.rs::closure_is_disjoint_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    'if let Some(hit) = Some(raw contains) negated inside closure': 'lib.rs::closure_if_let_some_wrap_contains_probe: unmodeled raw-membership callable flow requires CompleteSet',
    '24.3 struct field named decoded assigned raw get then is_none': 'lib.rs::r24_decoded_field_assign_probe: raw absence through unmodeled assignment destination requires CompleteSet',
    '24.3 non-Entry generic Slot decoded field get is_none': 'lib.rs::r24_slot_decoded_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '24.4 mut tuple alias write raw get then is_none': 'lib.rs::r24_mut_tuple_alias_probe: raw absence through unmodeled assignment destination requires CompleteSet',
    '24.4 mut array alias write raw get then is_none': 'lib.rs::r24_mut_array_alias_probe: raw absence through unmodeled assignment destination requires CompleteSet',
    '24.4 Option clone_from raw get then is_none': 'lib.rs::r24_clone_from_get_probe: unmodeled raw-membership method argument requires CompleteSet',
    '24.4 Option replace raw get then flatten is_none': 'lib.rs::r24_replace_get_probe: unmodeled raw-membership method argument requires CompleteSet',
    '24.5 block-local callee inner mark in raw if': 'lib.rs::r24_block_local_callee_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '24.5 if let Some mut call wrapped mark in raw if': 'lib.rs::r24_if_let_wrapped_callee_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '24.5 identity wrapped mark in raw get map': 'lib.rs::r24_identity_callee_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '24.5 Some unwrap mark in raw get map': 'lib.rs::r24_some_unwrap_callee_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '24.6 short-circuit and return true in closure if cond': 'lib.rs::r24_sc_return_true_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '24.6 short-circuit and break true in loop if cond': 'lib.rs::r24_sc_break_true_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '24.6 let else return false then negated closure': 'lib.rs::r24_let_else_closure_neg_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '24.6 try operator raw get in closure then is_none': 'lib.rs::r24_try_get_closure_probe: raw absence through try operator requires CompleteSet',
    '24.7 repeat array raw get then is_none': 'lib.rs::r24_repeat_get_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '24.7 vec macro raw get then is_none': 'lib.rs::r24_vec_get_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '24.7 if let iter next payload negated via bind_cond_lets': 'lib.rs::r24_if_let_iter_next_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '24.7 while let iter next payload negated via bind_cond_lets': 'lib.rs::r24_while_let_iter_next_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '24.7 match iter next payload is_none': 'lib.rs::r24_match_iter_next_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '24.7 for loop over array raw contains early return on negated': 'lib.rs::r24_for_array_contains_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '24.8 BTreeSet range count eq zero': 'lib.rs::r24_range_count_zero_probe: raw absence through filtered iterator count requires CompleteSet',
    '24.8 set intersection operator is_empty': 'lib.rs::r24_set_bitand_op_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '24.8 destructive clone remove negated': 'lib.rs::r24_clone_remove_neg_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '24.8 destructive clone retain is_empty': 'lib.rs::r24_clone_retain_empty_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '24.9 Peekable next_if method callback mutation': 'lib.rs::r24_peekable_next_if_probe: raw absence through conditional assignment requires CompleteSet',
    '24.9 associated Peekable next_if callback mutation': 'lib.rs::r24_assoc_peekable_next_if_probe: raw absence through mutated collection requires CompleteSet',
    '24.10 once find_map raw get is_none': 'lib.rs::r24_once_find_map_get_probe: unmodeled raw-membership callable flow requires CompleteSet',
    '24.10 Some map raw contains if let negated': 'lib.rs::r24_some_map_contains_probe: unmodeled raw-membership callable flow requires CompleteSet',
    '24.10 from_fn around filtered raw iter count zero': 'lib.rs::r24_from_fn_filtered_probe: raw absence through filtered iterator count requires CompleteSet',
    '24.10 raw iter map collect Option is_some': 'lib.rs::r24_collect_option_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '25.3 shadowed local struct Entry decoded field get is_none': 'lib.rs::r25_shadowed_entry_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '25.4 Option replace raw collection then unwrap get is_none': 'lib.rs::r25_replace_raw_coll_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '25.4 mut tuple alias write Some raw collection then get is_none': 'lib.rs::r25_tuple_alias_raw_coll_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '25.4 Vec push raw collection then get is_none': 'lib.rs::r25_vec_push_raw_coll_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '25.4 untyped local closure taking raw collection': 'lib.rs::r25_untyped_local_closure_raw_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '25.5 array raw get into_iter any closure is_none': 'lib.rs::r25_array_any_is_none_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '25.5 array raw contains next is_some_and negated': 'lib.rs::r25_next_is_some_and_neg_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '25.5 Some raw collection is_some_and get is_none': 'lib.rs::r25_some_raw_is_some_and_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '25.5 array raw get iter any Option::is_none': 'lib.rs::r25_array_any_fn_is_none_probe: unmodeled raw-membership callable flow requires CompleteSet',
    '25.6 once_with mark inside raw if': 'lib.rs::r25_once_with_mark_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '25.6 None unwrap_or_else mark inside raw if': 'lib.rs::r25_unwrap_or_else_mark_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '25.6 true then mark inside raw if': 'lib.rs::r25_true_then_mark_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '25.7 raw get try operator then found true ignored return': 'lib.rs::r25_try_continuation_probe: raw absence through try operator requires CompleteSet',
    '25.7 nested if try operator then found true ignored return': 'lib.rs::r25_nested_if_try_continuation_probe: raw absence through try operator requires CompleteSet',
    '25.7 for loop if raw contains continue else return true': 'lib.rs::r25_if_continue_probe: raw absence through early return requires CompleteSet',
    '25.7 labeled block if raw contains valueless break else return true': 'lib.rs::r25_if_valueless_break_probe: raw absence through early return requires CompleteSet',
    '25.8 matches array raw get next Some None': 'lib.rs::r25_matches_some_none_probe: raw absence through matches! requires completeness-carrying evidence',
    '25.8 if let Some false array raw contains next': 'lib.rs::r25_if_let_some_false_probe: raw absence through if-let pattern requires CompleteSet',
    '25.8 let zero range count else return false': 'lib.rs::r25_let_zero_range_count_probe: raw absence through let-else requires CompleteSet',
    '25.9 slice get 0 on array raw contains negated': 'lib.rs::r25_slice_get_zero_probe: raw absence through container element search requires CompleteSet',
    '25.10 cloned set insert direct absence': 'lib.rs::r25_clone_insert_absence_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '25.10 cloned set replace eq None': 'lib.rs::r25_clone_replace_none_probe: unmodeled membership boolean comparison requires CompleteSet',
    '25.10 cloned set remove then len eq prev': 'lib.rs::r25_clone_remove_len_probe: raw absence through filtered iterator count requires CompleteSet',
    '25.10 set union count gt raw len': 'lib.rs::r25_union_count_gt_len_probe: raw absence through filtered iterator count requires CompleteSet',
    '25.11 for loop over cloned raw set early return false': 'lib.rs::r25_for_clone_set_probe: raw absence through early return requires CompleteSet',
    '25.12 range bound raw get then start is_none': 'lib.rs::r25_range_bound_get_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '25.12 vec repeat filtered count then is_empty': 'lib.rs::r25_vec_repeat_count_probe: raw absence through filtered count method requires CompleteSet',
    '25.12 range 0..filtered_count next is_none': 'lib.rs::r25_range_count_next_probe: raw absence through filtered count method requires CompleteSet',
    '26.2 package nested struct Entry fn decoded get is_none': 'package.rs::r26_nested_entry_probe: unmodeled raw-membership callable flow requires CompleteSet',
    '26.3 slice fill Some raw collection then get is_none': 'lib.rs::r26_slice_fill_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '26.3 Vec extend_from_slice raw collection then get is_none': 'lib.rs::r26_extend_from_slice_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '26.3 slice copy_from_slice raw collection then get is_none': 'lib.rs::r26_copy_from_slice_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '26.3 OnceCell get_or_init raw collection then get is_none': 'lib.rs::r26_once_cell_init_probe: unmodeled raw-membership method argument requires CompleteSet',
    '26.4 Some map returning raw collection then is_some_and is_none': 'lib.rs::r26_some_map_raw_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '26.4 true then_some raw collection then unwrap get is_none': 'lib.rs::r26_then_some_raw_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '26.4 once_with returning raw collection then any is_none': 'lib.rs::r26_once_with_raw_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '26.4 filter_map returning Some raw collection then any is_none': 'lib.rs::r26_filter_map_raw_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '26.5 for m in mark array true then m inside raw if': 'lib.rs::r26_for_mark_then_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '26.5 for m in mark array once_with m next inside raw if': 'lib.rs::r26_for_mark_once_with_probe: raw absence through a local boolean still requires completeness-carrying evidence',
    '26.6 block-scoped q try followed by found true': 'lib.rs::r26_block_try_escape_probe: raw absence through try operator requires CompleteSet',
    '26.6 tuple same-statement try and found true': 'lib.rs::r26_tuple_try_escape_probe: raw absence through try operator requires CompleteSet',
    '26.6 macro vec try followed by found true': 'lib.rs::r26_macro_vec_try_escape_probe: raw absence through try operator requires CompleteSet',
    '26.7 lowercase const absent in matches Some absent': 'lib.rs::r26_lowercase_const_pat_probe: raw absence through matches! requires completeness-carrying evidence',
    '26.8 array raw get contains None': 'lib.rs::r26_slice_contains_none_probe: raw absence through container element search requires CompleteSet',
    '26.8 array raw contains contains false': 'lib.rs::r26_slice_contains_false_probe: raw absence through container element search requires CompleteSet',
    '26.8 array raw get starts_with None': 'lib.rs::r26_slice_starts_with_none_probe: raw absence through container element search requires CompleteSet',
    '26.8 BTreeMap from raw contains get false is_some': 'lib.rs::r26_btreemap_get_false_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '26.8 HashSet from raw contains is_superset false': 'lib.rs::r26_hashset_superset_false_probe: unmodeled raw-membership callable flow requires CompleteSet',
    '26.9 double negation insert absence': 'lib.rs::r26_double_not_insert_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '26.9 negated insert eq false absence': 'lib.rs::r26_not_insert_eq_false_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '26.10 cloned set insert then ne original': 'lib.rs::r26_mutated_set_ne_probe: raw absence through filtered collection comparison requires CompleteSet',
    '26.10 cloned set remove then original is_subset': 'lib.rs::r26_mutated_set_is_subset_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '26.10 cloned set remove then iter size_hint eq prev': 'lib.rs::r26_mutated_set_size_hint_probe: raw absence through filtered iterator count requires CompleteSet',
    '26.10 inverted filtered count arithmetic 1 - n eq 1': 'lib.rs::r26_inverted_count_arith_probe: raw absence through filtered count arithmetic requires CompleteSet',
    '26.10 mutated set len saturating_sub prev gt 0': 'lib.rs::r26_len_saturating_sub_probe: raw absence through filtered iterator count requires CompleteSet',
    '26.11 array indexed by filtered range count': 'lib.rs::r26_index_filtered_count_probe: raw absence through indexed selection requires CompleteSet',
    '26.11 array indexed by raw contains as usize': 'lib.rs::r26_index_contains_usize_probe: raw absence through indexed selection requires CompleteSet',
    '27.1 uppercase local _1 set intersection is_empty': 'lib.rs::r27_uppercase_local_bitand_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.2 std::iter::zip raw slice any get is_none': 'lib.rs::r27_zip_raw_any_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.2 std::convert::identity Some raw is_some_and get is_none': 'lib.rs::r27_identity_some_raw_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.3 inferred return type closure -> _ get is_none': 'lib.rs::r27_inferred_ret_closure_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '27.3 array-returning helper fn probe -> [bool; 1]': 'lib.rs::r27_array_bool_return_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '27.4 range chain count eq 1': 'lib.rs::r27_range_chain_count_probe: raw absence through filtered iterator count requires CompleteSet',
    '27.4 array range next flatten count eq 1': 'lib.rs::r27_array_flatten_count_probe: raw absence through filtered iterator count requires CompleteSet',
    '27.5 mutated set iter nth is_some': 'lib.rs::r27_mutated_set_nth_probe: raw absence through mutated collection requires CompleteSet',
    '27.5 mutated set iter skip next is_some': 'lib.rs::r27_mutated_set_skip_probe: raw absence through mutated collection requires CompleteSet',
    '27.6 unary neg filtered count eq 0': 'lib.rs::r27_unary_neg_count_probe: raw absence through filtered iterator count requires CompleteSet',
    '27.6 double bitwise not filtered count index': 'lib.rs::r27_double_bitnot_count_probe: raw absence through indexed selection requires CompleteSet',
    '27.7 slice swap_with_slice raw receiver into mut target': 'lib.rs::r27_swap_with_slice_probe: unmodeled raw-membership method argument requires CompleteSet',
    '27.7 std::mem::swap raw first arg into mut target': 'lib.rs::r27_mem_swap_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.7 raw clone_into mut target then get is_none': 'lib.rs::r27_clone_into_probe: unmodeled raw-membership method argument requires CompleteSet',
    '27.8 fold seed raw collection then get is_none': 'lib.rs::r27_fold_seed_raw_probe: raw absence through container element search requires CompleteSet',
    '27.8 Some map_or callback returning Some raw then get is_none': 'lib.rs::r27_map_or_cb_raw_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.8 local producer binding once_with returning raw': 'lib.rs::r27_local_producer_probe: unmodeled raw-membership callable flow requires CompleteSet',
    '27.9 nested Some Some raw is_some_and get is_none': 'lib.rs::r27_nested_some_some_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.9 Result Err raw is_err_and get is_none': 'lib.rs::r27_result_err_raw_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.9 tuple struct Wrap Some raw field 0 is_some_and': 'lib.rs::r27_wrap_field0_raw_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.10 matches guard binding Some s get is_none': 'lib.rs::r27_matches_guard_bind_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.10 at-subpattern binding tuple raw get is_none': 'lib.rs::r27_at_subpat_bind_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.10 Pat::Or binding tuple Some s get is_none': 'lib.rs::r27_pat_or_bind_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.10 match arm guard bound s contains x else true': 'lib.rs::r27_match_arm_guard_bind_probe: guarded membership match on raw collection requires CompleteSet',
    '27.10 let-chain if let Some s && s contains x else true': 'lib.rs::r27_let_chain_else_true_probe: unmodeled raw-membership if/else polarity requires CompleteSet',
    '27.11 local struct One destructure raw get is_none': 'lib.rs::r27_local_struct_one_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.11 direct Resolution One raw destructure get is_none': 'lib.rs::r27_direct_resolution_one_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.12 item macro generated const _0 in matches Some _0': 'lib.rs::r27_macro_const_pat_probe: raw absence through matches! requires completeness-carrying evidence',
    '27.13 implicit format capture got eq None': 'lib.rs::r27_format_implicit_capture_probe: raw absence through filtered collection comparison requires CompleteSet',
    '27.13 format raw set strip_prefix is_some': 'lib.rs::r27_format_raw_set_strip_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '27.14 slice is_sorted on raw get array': 'lib.rs::r27_slice_is_sorted_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '27.14 UFCS slice is_sorted on raw get array': 'lib.rs::r27_ufcs_is_sorted_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '27.14 array raw get position is_some is_some_and eq 1': 'lib.rs::r27_position_is_some_and_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '27.14 chain sentinel if let Some 0': 'lib.rs::r27_chain_sentinel_if_let_probe: raw absence through if-let pattern requires CompleteSet',
    '27.15 negated block early return insert absence': 'lib.rs::r27_neg_block_return_insert_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '28.1 negated loop break raw contains': 'lib.rs::r28_neg_loop_break_contains_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '28.1 negated labeled block break raw get is_some': 'lib.rs::r28_neg_block_break_is_some_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '28.1 negated loop break negated insert': 'lib.rs::r28_neg_loop_break_neg_insert_probe: raw absence through mutated collection requires CompleteSet',
    '28.2 sliced array raw iter any get is_none': 'lib.rs::r28_slice_view_raw_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '28.2 slice rest pattern ref rest iter any get is_none': 'lib.rs::r28_slice_rest_pat_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '28.3 range map chain sentinel next map unwrap': 'lib.rs::r28_chain_sentinel_map_unwrap_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '28.3 range map chain sentinel next unwrap_or false': 'lib.rs::r28_chain_sentinel_unwrap_or_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '28.3 let Some 0 range map chain next else return false': 'lib.rs::r28_chain_sentinel_let_else_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '28.3 UFCS Option::is_some_and range map chain next': 'lib.rs::r28_chain_sentinel_ufcs_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '28.3 mixed array raw get map false Some true flatten next unwrap': 'lib.rs::r28_mixed_array_flatten_sentinel_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '28.4 branching standard macro shadowing vec': 'lib.rs: standard expression macro shadowing is outside the closed grammar',
    '28.4 non-cyclic binary DAG macro expansion budget': 'lib.rs: macro expansion budget exceeded',
    '28.5 array Some raw enumerate any is_some_and get is_none': 'lib.rs::r28_enumerate_nested_raw_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '28.6 Option from raw via into then is_some_and get is_none': 'lib.rs::r28_into_option_raw_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '28.6 std::slice::from_ref raw iter any get is_none': 'lib.rs::r28_slice_from_ref_raw_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '28.6 Into Option into raw is_some_and get is_none': 'lib.rs::r28_ufcs_into_option_raw_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '28.7 projected return bool Not Output get is_none': 'lib.rs::r28_projected_bool_ret_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '28.7 multi-tuple helper fn probe2 returning (bool, bool)': 'lib.rs::r28_multi_tuple_bool_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '28.7 Result<(), bool> helper carrying miss in Err': 'lib.rs::r28_result_err_bool_probe: unmodeled raw-membership callable flow requires CompleteSet',
    '28.8 generic impl IntoIterator helper hiding find is_none': 'lib.rs::r28_generic_into_iter_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '28.8 where-clause IntoIterator helper hiding all': 'lib.rs::r28_where_into_iter_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '28.9 second guarded match arm hides true fallback': 'lib.rs::r28_second_guard_fallback_probe: guarded membership match on raw collection requires CompleteSet',
    '28.10 zero-padded dynamic width format capture': 'lib.rs::r28_format_zero_pad_width_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '28.11 raw iter map min unwrap_or false': 'lib.rs::r28_raw_iter_min_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '28.11 raw iter is_sorted_by absence': 'lib.rs::r28_raw_iter_is_sorted_by_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '28.11 raw iter map reduce AND absence': 'lib.rs::r28_raw_iter_reduce_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '28.11 raw iter map product eq 1': 'lib.rs::r28_raw_iter_product_one_probe: raw absence through filtered iterator count requires CompleteSet',
    '28.11 raw iter fold false absence': 'lib.rs::r28_raw_iter_fold_false_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '28.12 nested negated insert method not': 'lib.rs::r28_nested_insert_not_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '28.12 split_at outside closure preserves slice depth': 'lib.rs::r28_split_at_outer_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '28.12 from_fn sentinel generator into flatten next unwrap': 'lib.rs::r28_from_fn_sentinel_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '28.12 Option replace outside closure propagates raw': 'lib.rs::r28_outer_replace_raw_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '28.12 generic return helper fn probe_gen<T> -> T': 'lib.rs::r28_generic_return_probe: unmodeled raw-membership callable flow requires CompleteSet',
    '29.1 impl Probe established_story_roles bool': 'lib.rs::established_story_roles: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '29.1 impl Probe established_story_roles tuple': 'lib.rs::established_story_roles: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '29.2 impl Probe check_media local fn media_kind': 'lib.rs::check_media: raw absence through unmodeled method on tracked value requires CompleteSet',
    '29.2 impl Probe check_media local fn possible_drawing_targets': 'lib.rs::check_media: raw absence through unmodeled method on tracked value requires CompleteSet',
    '29.3 Iterator::enumerate outer binding': 'lib.rs::r29_assoc_enumerate_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.3 local alias Iterator::enumerate': 'lib.rs::r29_alias_enumerate_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.4 split_at_checked unwrap': 'lib.rs::r29_split_at_checked_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.4 arr.get(..) unwrap': 'lib.rs::r29_arr_get_range_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.4 UFCS slice split_at': 'lib.rs::r29_ufcs_split_at_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.4 split_first unwrap': 'lib.rs::r29_split_first_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.5 o.get_or_insert_with lazy raw': 'lib.rs::r29_get_or_insert_with_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.5 Option::get_or_insert_with lazy raw': 'lib.rs::r29_assoc_get_or_insert_with_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '29.6 bound mutator Option::replace inside closure': 'lib.rs::r29_bound_mutator_inner_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.6 bound mutator Option::replace outer': 'lib.rs::r29_bound_mutator_outer_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.7 mutable ref dest.replace raw': 'lib.rs::r29_mut_ref_replace_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.7 deref mut ref *(&mut o) = Some(raw)': 'lib.rs::r29_deref_mut_assign_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.7 nested slot.replace(&mut o) then replace raw': 'lib.rs::r29_nested_slot_mut_ref_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.8 outer.replace(Some(raw)) unwrap': 'lib.rs::r29_outer_replace_some_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.8 vec push Some(raw) index 0': 'lib.rs::r29_vec_push_some_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.9 renamed IntoIterator as Entries bound': 'lib.rs::r29_renamed_entries_bound_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '29.9 renamed IntoIterator as Entries where clause': 'lib.rs::r29_renamed_entries_where_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '29.9 qualified crate::MySet param alias': 'lib.rs::r29_crate_myset_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '29.9 chained self::A as B trait alias': 'lib.rs::r29_chained_self_trait_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '29.10 qualified crate::Decision type alias': 'lib.rs::r29_crate_decision_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '29.10 generic associated T::Output return': 'lib.rs::r29_assoc_output_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '29.10 tuple struct Decision(bool) wrapper': 'lib.rs::r29_tuple_decision_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '29.10 mixed named struct Decision { ok: bool, tag: u8 }': 'lib.rs::r29_mixed_decision_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '29.10 enum Decision { Flag(bool) }': 'lib.rs::r29_enum_decision_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '29.11 raw iter map eq absence': 'lib.rs::r29_raw_iter_eq_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.11 associated Iterator::eq raw iter absence': 'lib.rs::r29_assoc_iter_eq_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '29.12 Unicode U+2118 width capture': 'lib.rs::r29_unicode_weierstrass_width_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '29.12 Unicode combining x\\u0301 width capture': 'lib.rs::r29_unicode_combining_width_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '29.14 negative negated unwrap_or_default': 'lib.rs::r29_neg_unwrap_or_default_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '29.14 negative custom Default struct unwrap_or_default': 'lib.rs::r29_custom_default_unwrap_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '30.1 Fake::map unwrap_or_default': 'lib.rs::r30_fake_map_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '30.1 Fake::unwrap_or_default': 'lib.rs::r30_fake_unwrap_probe: unmodeled raw-membership callable flow requires CompleteSet',
    '30.1 Fake(r.get(id)).map unwrap_or_default': 'lib.rs::r30_fake_opt_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '30.1 shadowed Option::map unwrap_or_default': 'lib.rs::r30_shadow_opt_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '30.2 exhausted A9 alias before raw MySet param': 'lib.rs::r30_a9_myset_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '30.2 struct Holder wrapping raw set': 'lib.rs::r30_holder_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '30.3 17-way alias array overflow': 'lib.rs::r30_alias_overflow_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.3 34-hop alias chain overflow': 'lib.rs::r30_alias_chain_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.4 shadowing inner binding absorbs outer alias write': 'lib.rs::r30_shadow_outer_alias_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.5 let ref mut pattern borrow': 'lib.rs::r30_let_ref_mut_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.5 match ref mut pattern borrow': 'lib.rs::r30_match_ref_mut_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.6 Box::new(&mut o) wrapper': 'lib.rs::r30_box_mut_ref_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.6 tuple struct Slot(&mut o) wrapper': 'lib.rs::r30_slot_mut_ref_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.6 get_or_insert_with(|| &mut o) alias closure': 'lib.rs::r30_lazy_alias_slot_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.7 for dest in [&mut o] alias-only loop': 'lib.rs::r30_for_alias_only_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.7 Some(&mut o).map alias-only callback': 'lib.rs::r30_map_alias_only_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.7 destructured closure param |(s,)| write': 'lib.rs::r30_destructured_closure_param_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.7 closure capturing outer o via param': 'lib.rs::r30_closure_capture_outer_o_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.8 receiver side effect before method arg': 'lib.rs::r30_recv_effect_before_arg_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.8 earlier method arg side effect before later arg': 'lib.rs::r30_arg_effect_before_arg_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.9 2-iteration loop-carried raw transfer': 'lib.rs::r30_loop_second_iter_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.9 12-stage loop shift register': 'lib.rs::r30_loop_shift12_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.9 in-closure loop use on iteration 2': 'lib.rs::r30_loop_in_closure_iter2_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '30.10 direct local writer fn put(&mut o, &r)': 'lib.rs::r30_direct_writer_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '30.11 impl generic IntoIterator bound': 'lib.rs::r30_impl_iter_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '30.11 impl generic Not<Output = bool> return': 'lib.rs::r30_impl_not_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '30.12 type alias shadowing generic param I': 'lib.rs::r30_shadowed_generic_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '30.12 Unicode U+2118 generic param bound': 'lib.rs::r30_unicode_generic_probe: unsupported package Resolution operation; match One/Absent/Unknown/Ambiguous explicitly',
    '30.13 body-local type alias shadowing signature return': 'lib.rs::r30_body_local_alias_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '30.14 defaulted generic struct Decision<T = bool>': 'lib.rs::r30_default_generic_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '30.15 unrelated producer returning JoinCompletion': 'lib.rs::r30_join_completion_miss_probe: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '30.16 Kelvin sign U+212A vs ASCII K format width': 'lib.rs::r30_kelvin_width_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '30.16 NFC vs NFD identifier binding/use': 'lib.rs::r30_nfc_nfd_ident_probe: raw absence cannot be verified across non-ASCII identifiers under NFC normalization',
    '30.17 aliased Resolution::discovered literal true': 'package.rs::entry_by_name: literal true is not package completeness evidence',
    '30.17 parenthesized (Resolution::discovered) literal true': 'package.rs::entry_by_name: literal true is not package completeness evidence',
    '31.1 impl Into<&MySet> trait arg': 'lib.rs::r31_impl_into_miss: raw absence through unmodeled method on tracked value requires CompleteSet',
    '31.1 I: Into<&MySet> generic bound arg': 'lib.rs::r31_gen_into_miss: raw absence through unmodeled method on tracked value requires CompleteSet',
    '31.1 impl Fn() -> &MySet callable output': 'lib.rs::r31_impl_fn_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '31.1 bare fn() -> &MySet callable output': 'lib.rs::r31_bare_fn_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '31.1 where F: FnOnce() -> &MySet callable output': 'lib.rs::r31_where_fnonce_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '31.2 use crate as root; &root::MySet': 'lib.rs::r31_root_set_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '31.2 use crate as root; -> root::Verdict2': 'lib.rs::r31_root_verdict_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '31.2 use crate as root; &root::X Resolution': 'lib.rs::r31_root_res_miss: package Resolution match must explicitly cover One, Absent, Unknown and Ambiguous',
    '31.3 caller generic captures name inside file alias': 'lib.rs::r31_generic_capture_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '31.4 chained Resolution import alias': 'lib.rs::r31_chained_res_miss: package Resolution match must explicitly cover One, Absent, Unknown and Ambiguous',
    '31.4 defaulted Resolution type alias': 'lib.rs::r31_default_res_miss: package Resolution match must explicitly cover One, Absent, Unknown and Ambiguous',
    '31.4 66-alias Resolution chain exhaustion': 'lib.rs::r31_chain66_res_miss: package Resolution match must explicitly cover One, Absent, Unknown and Ambiguous',
    '31.5 Kelvin sign U+212A generic param to ASCII K': 'lib.rs::r31_kelvin_generic_miss: unsupported package Resolution operation; match One/Absent/Unknown/Ambiguous explicitly',
    '31.6 Boxed(x) after assignment': 'lib.rs::r31_boxed_assign_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.6 Boxed(identity(&r))': 'lib.rs::r31_boxed_identity_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.6 Bag::put(identity(&r))': 'lib.rs::r31_bag_put_identity_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.6 detached Boxed param field': 'lib.rs::r31_detached_boxed_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '31.7 Fake::map unwrap_or(false)': 'lib.rs::r31_fake_map_unwrap_or_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '31.7 Fake::map is_some': 'lib.rs::r31_fake_map_is_some_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '31.7 Fake::unwrap_or(r.get(id).map(|_| true), false)': 'lib.rs::r31_fake_unwrap_or_probe: unmodeled raw-membership callable flow requires CompleteSet',
    '31.7 Fake(r.get(id).map(|_| true)).unwrap_or(false)': 'lib.rs::r31_fake_wrap_unwrap_or_probe: raw absence through unmodeled method on tracked value requires CompleteSet',
    '31.9 11-stage alias shift register': 'lib.rs::r31_alias_shift11_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.9 12-stage alias shift register': 'lib.rs::r31_alias_shift12_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.10 repeated closure step(); step();': 'lib.rs::r31_step_twice_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.10 for_each repeated captured write': 'lib.rs::r31_for_each_step_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.11 true.then_some(&mut o).unwrap()': 'lib.rs::r31_then_some_alias_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.11 None.or(Some(&mut o)).unwrap()': 'lib.rs::r31_or_some_alias_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.12 put(&mut slot, &mut o) alias-before-raw': 'lib.rs::r31_put_alias_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.12 closure writer storing &mut o into slot': 'lib.rs::r31_closure_put_alias_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.13 packed tuple put((&mut o, &r))': 'lib.rs::r31_packed_arg_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.13 receiver Bag(&r).put(&mut o)': 'lib.rs::r31_recv_bag_put_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.14 local P.get(&mut o, &r) method writer': 'lib.rs::r31_p_get_writer_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.14 local Bag::get(&mut self, v) receiver writer': 'lib.rs::r31_bag_get_writer_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.15 local Bag::slot(&mut self) receiver borrow': 'lib.rs::r31_bag_slot_borrow_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.15 local Bag::as_ref(&mut self) receiver borrow': 'lib.rs::r31_bag_as_ref_borrow_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.16 Cell::set via shared &c': 'lib.rs::r31_cell_shared_set_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.16 RefCell::replace via shared &c': 'lib.rs::r31_refcell_shared_replace_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '31.18 35-node Cell graph BFS traversal overflow': 'lib.rs::r31_bfs35_overflow_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '32 Rc<Cell>::clone shared alias': 'lib.rs::r32_rc_clone_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '32 Arc<Cell>::clone shared alias': 'lib.rs::r32_arc_clone_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '32 put(&mut slot, d); let h = slot.unwrap(); h.set': 'lib.rs::r32_sharedvia2_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '32 put(&mut slot, &c); let d = slot.unwrap(); d.set': 'lib.rs::r32_shareslot_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '32 qualified crate::cell() factory': 'lib.rs::r32_factory_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '32 UFCS <Cell as Default>::default()': 'lib.rs::r32_ufcs_cell_default_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '32 local Bag::iter(&mut self)': 'lib.rs::r32_bag_iter_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '32 qualified crate::make() Bag::get': 'lib.rs::r32_qual_get_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '32 qualified crate::make() Bag::slot': 'lib.rs::r32_qual_slot_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '32 qualified crate::make() Bag::iter': 'lib.rs::r32_qual_iter_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '32 aliased type MyBag<T> = Bag<T>; make().slot()': 'lib.rs::r32_alias_bag_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '32 UFCS <Bag as Default>::default().get()': 'lib.rs::r32_ufcs_bag_get_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '32 Option::insert mut ref return': 'lib.rs::r32_option_insert_mut_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    "32 where &'a MySet: From<T> <&MySet>::from": 'lib.rs::r32_from_qself_miss: raw collection escape outside the closed observation grammar requires CompleteSet',
    "32 where &'a MySet: From<T> From::from": 'lib.rs::r32_from_trait_miss: raw collection escape outside the closed observation grammar requires CompleteSet',
    "32 where &'a MySet: From<T> x.into()": 'lib.rs::r32_from_into_miss: raw absence through unmodeled method on tracked value requires CompleteSet',
    '32 bare fn() -> &Resolution<String>': 'lib.rs::r32_res_bare_miss: package Resolution match must explicitly cover One, Absent, Unknown and Ambiguous',
    '32 impl Fn() -> &Resolution<String>': 'lib.rs::r32_res_impl_miss: package Resolution match must explicitly cover One, Absent, Unknown and Ambiguous',
    '32 where F: FnOnce() -> &Resolution<String>': 'lib.rs::r32_res_where_miss: package Resolution match must explicitly cover One, Absent, Unknown and Ambiguous',
    '32 scan_part_matching_bindings matched.is_empty()': 'scan.rs::scan_part_matching_bindings: raw absence through mutated collection requires CompleteSet',
    '32 scan_part_matching_bindings match_binding.is_none()': 'scan.rs::scan_part_matching_bindings: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '32 detached enum H::S(&MySet)': 'lib.rs::r32_detached_enum_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '32 detached owned struct H { value: MySet }': 'lib.rs::r32_detached_own_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '32 detached aliased RefSet field': 'lib.rs::r32_detached_refalias_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '32 detached aliased BoxA = Boxed': 'lib.rs::r32_detached_aliasbox_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '32 detached defaulted Boxed<T = &MySet>': 'lib.rs::r32_detached_default_gen_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
    '33 esr repeat_return': 'lib.rs::r33_repeat_return_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '33 esr repeat_cell': 'lib.rs::r33_repeat_cell_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '33 esr celldefault': 'lib.rs::r33_celldefault_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '33 esr cellfrom': 'lib.rs::r33_cellfrom_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '33 esr rcclone': 'lib.rs::r33_rcclone_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '33 esr owned struct escape': 'lib.rs::r33_owned_struct_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '33 esr holder escape': 'lib.rs::r33_holder: raw collection escape outside the closed observation grammar requires CompleteSet',
    '33 esr aliased fn pointer escape': 'lib.rs::r33_aliased_esr: raw collection escape outside the closed observation grammar requires CompleteSet',
    '33 esr iter escape into Some': 'lib.rs::r33_iter_escape_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '33 esr into escape': 'lib.rs::r33_into_escape_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '33 esr lazy unwrap_or_else mut alias': 'lib.rs::r33_lazy_alias_probe: raw collection escape outside the closed observation grammar requires CompleteSet',
    '33 detached impl Fn() -> H(&MySet)': 'lib.rs::r33_detached_ret_h_miss: raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness',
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
    if len(MUTATION_INVENTORY) != 539 or inventory_digest() != '3b078c49f0936df5a903fdddb1ec647a697d5a8a10c5f532ce8cf143f2b37618':
        raise ValueError('pinned mutation inventory changed')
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
    if len(POSITIVE_INVENTORY) != 36:
        raise ValueError('pinned positive-control count changed')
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
    mutations=checked_mutations()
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
    sources={p.name:p.read_text() for p in (root/'src').glob('*.rs')}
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
