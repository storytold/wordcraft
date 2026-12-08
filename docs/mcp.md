# MCP server

> **Last updated:** 2026-12-02 · Agents in the open window: while ArtCraft Launcher › Settings › AI agents is on, plain `wordcraft-cli mcp` sends each tool call to the open WordCraft window, confined to its agent folder, and `agent_folders` says where that is; `--connect` is deprecated (#8415). Earlier: #3628: automation can't add fields Word acts on with any command, nor with the control channel's keys, text and clicks, nor in markup kept as read. Earlier: `wordcraft-cli mcp` starts only with both `--automation-read-root` and `--automation-write-root` (#7124, shared rule 18). Earlier: The protocol core is the shared `craft-mcp-server` crate (#778); `click` and `key` list every argument they accept. Delivery review fixes for #2596: unknown outcomes are not replayed, including image exports to a path; invalid UTF-8 returns a parse error without stopping later requests.

WordCraft speaks the [Model Context Protocol](https://modelcontextprotocol.io) over stdio, so
Claude and other agents can write and edit documents.

## With the ArtCraft Launcher

Turn on **ArtCraft Launcher › Settings › AI agents › Let AI agents use Craft apps**. The launcher
adds one `ArtCraft` entry to your AI apps (Claude Desktop, Claude Code, Cursor, LM Studio), which
reaches every Craft app installed; WordCraft writes no MCP client configuration itself. While the
switch is on:

- The open WordCraft window takes agents. Its agent link listens on loopback (127.0.0.1) with a
  token kept in an owner-only file in the settings folder (`agent-control.token`), and publishes
  where in `agent-connection.json` there. Turning the switch off stops it and removes the file,
  with no restart. File › Options › Agents shows where it stands.
- `wordcraft-cli mcp` (what the launcher starts) reads that file before every tool call, so
  WordCraft may open, close or change port while the AI app stays connected. It signs in with the
  challenge handshake: the window proves it holds the token before anything derived from the token
  is sent ([Token](control-protocol.md#token)). Calls then act in the window: the person sees the
  document change, and `screenshot`, `click`, `key` and `ui_inspect` work.
- What agents do in the window reads and writes only in the **agent folders**: by default
  `Documents/ArtCraft/Agents/WordCraft` (made when first used), or the folders chosen in File ›
  Options › Agents. That covers their commands, the screenshots they save, and the keys and clicks
  they send: an agent's Ctrl+S on a document saved elsewhere is refused, the person's own is not.
  The `agent_folders` tool tells an agent where they are. Agents can't change these settings.
- While WordCraft is closed, File › Options › Agents › *When WordCraft is closed* decides what a
  tool call does: **Open WordCraft** (the default; it starts the app and waits up to 45 s for it),
  **Work without a window** (a headless session in the agent folders), or **Ask to open WordCraft**
  (the call fails and says so). `--when-closed launch|headless|error` overrides it for one server.
  A session that went headless stays headless, so documents don't move under the agent.

Without the suite's `AI-MCP` flag (`ArtCraft/flags.toml`) the launcher's switch means nothing and
`mcp` works as below. A WordCraft Nightly window takes no agents.

## Headless

```sh
wordcraft-cli mcp --automation-read-root /work/project --automation-write-root /work/project/out
```

With `--headless`, or while the launcher's switch is off, the server runs a headless session (no
window) and starts only with both roots: see [Confining file access](#confining-file-access).
Without them it stops with an error naming the two flags (shared rule 18, #7124). With the switch
on, roots given to `mcp` replace the agent folders for its headless sessions.

`--connect HOST:PORT` is deprecated and will be removed in the next release: plain `mcp` finds the
open window by itself. Until then `--connect` prints a note on standard error and is otherwise
ignored. `wordcraft --control PORT` still starts a control channel for scripts and tests
([control protocol](control-protocol.md)); `mcp` doesn't use it, and it is not confined.

The window client's calls are tried again once when nothing was sent yet or the call only reads;
a mutation whose outcome is unknown is never sent again (see below).

## Delivery failures

The window client retries a request once if no write was attempted (for example, a failed
connection). Once sending starts, a write or flush failure can mean the app already received
the complete JSON body, even if its newline was not delivered. A lost reply has the same
uncertainty. Mutations then return an `outcome unknown` error and are never automatically
resent; inspect the document before deciding whether to repeat the operation yourself.

Read-only inspection and in-memory `ui.render` / `ui.screenshot` calls may retry once. With a
string `path`, rendering or taking a screenshot writes a file and is not retried after an
unknown outcome. Unreadable replies are reported as errors without replaying the request.

On stdio, an invalid UTF-8 request line returns JSON-RPC parse error `-32700`. It never reaches
the backend, and the server continues with the next line instead of substituting characters
in text or paths.

The protocol core (framing, lifecycle, `tools/*`, `resources/*`) is the shared `craft-mcp-server`
crate; WordCraft supplies the tools, resources and instructions. What that means for a client:

- A request line over 1 MiB gets `-32600` "request too large" and the server keeps serving.
- A JSON-RPC batch holds at most 1000 messages; a larger one gets `-32600` "batch too large".
- A `tools/call` whose arguments do not match the tool's schema (a missing required argument, an
  argument the tool does not list, or one of the wrong type) or that names an unknown tool returns
  a tool result with `isError: true` naming the problem, not a JSON-RPC error.
- `resources/read` with no `uri` is `-32002` (unknown resource), like any unknown `uri`.
- `initialize` reports `listChanged: false` for tools and resources; `prompts/list` is empty.

## Scripts from the command line

`wordcraft-cli run --script job.json` (`--script -` reads standard input) runs the commands in a
file, in order, exactly like repeated `--cmd`, and then saves. Use it to generate a DOCX and its
PDF in one run without a window:

```json
{"template": "sample",
 "commands": [{"command": "select.text", "params": {"text": "Membership"}},
              {"command": "format.bold"},
              "caret.docEnd"],
 "save": ["out.docx", "out.pdf"]}
```

`file` (a document to open) and `template` are optional, and `--file` / `--template` on the command
line win. A command is `{"command": id, "params": {…}}` or just the id. `save` is a path or a list;
each output's format follows its extension. Relative `file` and `save` paths resolve against the
script's folder (the working folder for stdin). `--cmd` flags run after the script's commands.
Repeat `--save OUT` to write additional outputs in command-line order, after the script's outputs.
Each `--save` requires a path. The run starts with one open document. `file.new` and `file.open`
open another one and make it active; later commands and the saves work on the active document.
`view.switchWindows` lists the open documents (with `--print` their ids show), and
`view.switchWindows={"id": n}` makes one active. A failing command stops the run with `command N (id): …` and exit
status 1, and nothing is saved. Every output is checked (known extension, folder exists) before the first is written. Paths inside command params (a picture to insert, say) are relative to the working folder, not the script's. Scripts are capped at 4 MiB.

With `--print`, successful commands write `id: <JSON>` records to stdout. Successful saves then
write `wrote <path>` confirmations on the same stream, including when `--print` is absent. A script
that consumes command results should parse the JSON only in the result records. Use the MCP server
for framed JSON responses.

## Tracked changes by an agent

Tracked changes and comments are recorded under the session's user name ("WordCraft User" by
default). Name the agent so reviewers can tell its edits from people's: start the headless server
with `wordcraft-cli mcp --automation-read-root DIR --automation-write-root DIR --author "Claude (copyedit)"`, or run
`file.setAuthor {"name": "Claude (copyedit)"}`. Turn tracking on explicitly with
`review.trackChanges {"value": true}`; without `value` it toggles, which turns tracking *off* in
a document that was saved with it on. `wordcraft-cli run` takes `--author` too.

## Confining file access

```sh
wordcraft-cli mcp --automation-read-root /work/project --automation-write-root /work/project/out
```

```json
{"mcpServers": {"wordcraft": {"command": "/abs/path/target/release/wordcraft-cli",
  "args": ["mcp", "--automation-read-root", "/work/project", "--automation-write-root", "/work/project/out"]}}}
```

The two flags (VectorCraft, PhotoCraft and the other Craft apps take the same ones, so one client
config works across the suite) keep the agent to the folders you give it:

- Every file a command reads must lie inside the **read root**: `open_document` and `file.open`,
  `file.newFromTemplate`, `insert.textFromFile` and `insert.object`, `insert.picture` and
  `picture.change` with a `path`, `mailings.recipients` with a `path` (csv, tsv, txt, xlsx, xlsm,
  ods), `review.compare` (`path` and `original`), the templates and documents `tools.updateStyles`,
  `styles.organizer` and `styles.copyFrom` read, and the folders `file.options` takes
  (`dictionariesFolder`, `userTemplatesFolder`). The pictures an opened HTML file names are read
  from beside that file and must be inside the read root too, even when the file was opened through
  a link (#3736).
- Every file a command writes must lie inside the **write root**: `save_document`, `file.save`,
  `file.saveAs`, `file.rename` (the file and its new name), `file.exportPdf`, `file.exportPng`, `file.printPdf`,
  `file.saveTemplate`, and `mailings.finish` with a `path`. `font.add` and `font.remove` change the
  user font folder, so they are refused when it is outside the write root (#3692), and so are
  `proof.installPack` and `proof.removePack`, which change the font store's `language-packs`
  folder. A save replaces
  the name it is given, so that name must be inside the write root as well as what it leads to:
  a link outside the root pointing in is refused (#3735).
- Read and write access are separate. Give the same folder twice for both; a root left out grants
  none of its access at the engine level. A headless `wordcraft-cli mcp` needs both flags and
  refuses to start with one or neither.
- A path is made absolute against the server's working directory, then its links are followed: a
  file (or folder) link that leads out of a root is outside it. For a file that doesn't exist yet,
  its nearest existing folder's links are followed and the rest must be plain names, so `..` below a
  folder that doesn't exist is refused, as is a link that leads nowhere (writing through it would
  create its target). The result is compared with the root by whole folder names: `/work2/x` is not
  inside `/work`. On Windows names are compared exactly after what exists is resolved to its real
  case (so `OUT\x` reaches the root `out` on an ordinary volume, but not in a case-sensitive
  folder), UNC paths (`\\server\share\...`) are resolved like drive-letter ones, and device names
  (`CON`, `NUL`, `COM1`, `COM¹`..., also followed by an extension or a colon) are refused.
- A refused path is an ordinary tool error the agent can read and correct, for example
  `automation path rejected: outside the write root /work/project/out: /etc/x.docx` or
  `automation filesystem access is not granted: write authority is absent: /work/project/out/x.docx`.
- The roots must be existing folders; a missing one stops the server with an error. Each flag is
  given once (`--flag <dir>` or `--flag=<dir>`).

The flags confine the headless server. In the open window the agent folders confine agents the
same way ([With the ArtCraft Launcher](#with-the-artcraft-launcher)). A control channel started
with `wordcraft --control` has no such flags yet and is not confined (#3695, #5819).

What the roots do not cover: commands that take no path (`text.insert`, `execute` of anything that
works on the open document) can still read and change that document, and `get_text` and
`inspect_document` return it. The Zotero commands talk to a local Zotero over a socket, not to files.
Anything that reads or writes a path goes through one place in the engine (`io::open_path_with`,
`io::save_path_with`, `io::read_file`, `io::write_file`); a test keeps command modules from
touching the file system on their own.

The checks hold for every thread of the server process. A path is checked, then opened: another
program that swaps a link in between can still win that race, so the roots keep an agent to the
files it was given rather than guarding against other software on the computer.

## Language packs

Spelling and hyphenation for languages other than English come as Language packs, installed into
the suite's font store (see [installing languages](spelling-dictionaries.md#language-packs)):

| Command | Params | Returns |
|---|---|---|
| `proof.packs` | `{"refresh"?: bool}` (fetch the pinned index again) | `{"packs": [{"locale", "name", "size", "licence", "class", "source" (upstream), "archive", "spelling", "hyphenation", "installed"}], "languages": [{"tags", "pack", "installed", "size", "proofing" (built_in, installed, own_dictionary, system_dictionary, install, grammar_built_in, not_available), "default"}] (Options › Language › Your languages), "installed": [...], "installing": [{"locale", "done", "total"}], "refreshing", "errors": {locale: message}, "network", "available"}` |
| `proof.installPack` | `{"locale": "nl"}` | `{"locale", "name", "licence", "installed": true}` (`"already": true` when it was); in the open window, `{"locale", "started": true}` |
| `proof.removePack` | `{"locale": "nl"}` | `{"locale", "installed": false}` |

None opens anything. Downloading is the font store's single consent setting: an agent can install
only while the person has turned it on in the app (File › Options › Language: Install or Add a
language…), and can never turn it on itself; otherwise `proof.installPack` fails with
*downloading is turned off*. `refresh` likewise needs it on. Every archive is checked against the
sha256 in the pinned index before it is unpacked. In the open window the commands act on the
app's packs, and an install or a `refresh` runs in the background so the window keeps working: the
command returns `"started": true` at once, and `proof.packs` shows it under `installing` (or
`refreshing`), then under `installed`, or its failure under `errors`. A removal waits until that
pack's install ends. Headless, they act on the same font store folder and return when done. The
web build has no packs.

A click or key sent with `click`/`key` on Add a language…, Install or Refresh never turns
downloading on either: only the person's own click does; the app shows why instead.

Installing reads the pinned index of craft-i18n's language-packs-2 release (75 languages). For
testing packs before they are released, set `CRAFT_LANGUAGE_PACK_INDEX` to another index (a URL or a path
to an `index.json`) when starting WordCraft or `wordcraft-cli`. That index isn't pinned, so the
sha256 of each archive only matches what that index says: it catches a broken download, not a
changed pack. `proof.packs` then returns `"index_override": "<url or path>"`, and the app shows the
test source in File › Options › Language and on the bar's Install.

## Fields Word acts on

An agent can be steered by text in the document it was asked to edit, so from MCP (in a headless
session and in the open window, whose agent link is a control channel) and from the control
channel WordCraft refuses to put into a document the field types Microsoft Word acts on
when it opens a document or updates its fields: `DDE` and `DDEAUTO` (Word offers to start another
program) and `INCLUDETEXT`, `INCLUDEPICTURE`, `LINK`, `IMPORT`, `INCLUDE`, `DATABASE` and `RD`
(Word fetches the target, over the network for a `\\server\share` path), also nested in another
field's code (#3628). The control channel's input counts too: keys, text and clicks sent with
`ui.key`, `ui.text` and `ui.click` (MCP's `key`, `type` and `click` tools), whether they reach a
shortcut, the ribbon or a dialog.

After every command run this way, no open document may hold such a field that it didn't hold
before (for a document the command opened: that the document it was run from didn't hold), nor
field markup WordCraft keeps as read and writes back unchanged (an element it doesn't model, a
legacy form field's definition, the markup of an embedded object, chart or diagram), whatever
field that markup holds. A command that breaks this is refused: the document it ran in is put back
as it was, and a document it opened is closed. The only exceptions are opening a file by its path
(`file.open`, `file.newFromTemplate`, and the original that `review.compare` and `review.combine`
open), since the file already holds its fields, and Undo and Redo, which put back what the
document held. The commands that bring content in also check before they change anything:

- a field code: `insert.field`, `fields.setCode` and the mail-merge rules;
- content brought in from elsewhere: a paste (any of the paste commands, the Spike), a file's
  text (`insert.textFromFile`, `insert.object`), a Quick Part or AutoText entry, and a document
  compared or combined with this one (`review.compare`, `review.combine`). A field whose very code
  the document already has is let through, so copying the document's own fields works. One cut
  without Track Changes has left the document, so pasting it back from automation is refused;
- a document whose bytes the agent supplies: `file.open` and `file.newFromTemplate` with
  `data`. When markup kept from such a file holds fields, the document loses all of its kept
  markup and is written from what WordCraft read.

The tool error reads, for example, `not available: DDEAUTO fields can't be inserted from
automation`. The person at the keyboard can still insert them. A host that needs them from
automation sets the environment variable `WORDCRAFT_ALLOW_ACTIVE_FIELDS=1` for the server or the
app; no command parameter turns the check off. `wordcraft-cli run` doesn't check: whoever runs it
can write a document's bytes directly, so the check would stop nothing. Not covered: parts of a
supplied document that WordCraft keeps without reading and no story refers to.

## Tools

| Tool | What it does |
|---|---|
| `list_commands` | every command (filter with `query`) — over 270 of them |
| `execute` | run one command: `{command: "insert.table", params: {rows: 3, cols: 4}}` (an empty table; for a filled one use `insert_table`) |
| `insert_table` | insert a filled table in one call: `{values: [["Month", "Cases"], ["January", 12]], header: true, style?}` (same as `insert.spreadsheet`) |
| `batch` | run several commands in order |
| `new_document` | blank, sample, letter, resume, report; opens beside the open documents |
| `open_document` / `save_document` | docx, doc (open only), odt, rtf, html, md, tex, txt, json; save also pdf, png |
| `list_documents` | the open documents: `id`, `title`, `path`, `dirty`, `active` |
| `type_text` | type at the caret (`paragraphs: true` splits lines into paragraphs: one undo step; each break is the Enter it stands for, so AutoFormat and AutoCorrect run and a one-line control refuses; at most 10,000 lines — the cap is `text.insert`'s own, so a control-channel or CLI call is held to it too) |
| `select_text` | select the n-th occurrence of some text |
| `get_text` / `inspect_document` | read the document back (verify without screenshots); a header or footer's `fields` mark those with `perPage` (PAGE, NUMPAGES, STYLEREF…), whose stored result isn't what every page shows (`render_page` shows that); `fieldsTruncated` means a part has more than the 200 listed; a field kept as a range (a TOC, a bibliography) gives at most 2000 characters of its result, with `resultTruncated` when it has more |
| `render_page` | a page as PNG |
| `parity` | feature coverage |
| `screenshot`, `click`, `key`, `ui_inspect` | the open window only |
| `agent_folders` | where agents put files to open and find what they saved: `read_folder`, `write_folder` (a path or `null`) |

### Several documents

`new_document` and `open_document` (the commands `file.new` and `file.open`) open another
document beside the ones already open and make it the active one; their reply carries its `id`.
`open_document` replaces a blank document nobody has used, and a file that is already open becomes
active again (`alreadyOpen`). `list_documents` lists the open documents with their ids.

Tools work on the active document. `execute`, `batch`, `type_text`, `select_text`, `get_text`,
`insert_table`, `inspect_document`, `render_page` and `save_document` also take `doc`, the id of another open
document: the tool works on that document and the active one stays active.

```json
{"name": "execute", "arguments": {"command": "text.insert", "params": {"text": "Hello"}, "doc": 3}}
```

An id that names no open document, or a value that isn't a whole number from 0 up, is a tool error.
`execute` with `view.switchWindows {"id": n}` makes a document active, and `file.closeDocument
{"id": n, "force"?: true}` closes one (unsaved changes need `force`); `file.close {"save"?: true, "force"?: true}` closes the shown
document, and unsaved changes need `save` (write, then close) or `force`. In the open window, `doc`
reaches the app's control channel (see [Open documents](control-protocol.md#open-documents)); the
app's window keeps showing the document it showed. `screenshot`, `click` and `key` act on the
window, so they work on the document on screen.

`insert.picture` and `insert.icon` leave the caret after the new picture, so typing next doesn't
replace it; Picture Format commands (`picture.*`, `arrange.*`) still act on it.

Resources: `wordcraft://document` (inspect) and `wordcraft://commands`.

The acceptance test `crates/mcp/src/tests.rs` writes a formatted document using MCP only.

## Character and paragraph properties

`format.set {"props": CharProps}`, `para.set {"props": ParaProps}`,
`styles.modify {"style": …, "chr"?: CharProps, "para"?: ParaProps}` and the `para` of
`table.newStyle` / `table.modifyStyle` take these two objects. Every field is optional: a field
left out keeps what the style chain gives. `styles.modify` refuses unknown keys in `chr` and `para`
— both top-level and inside nested objects such as borders, a border, the frame, tab stops, line
spacing, and text-effects fill — with a `Params` error (#9203, #9301); in `format.set`, `para.set`
and `table.newStyle` / `table.modifyStyle`, a field name the object doesn't know is ignored, not
refused, so check the spelling. Lengths are points. A colour is a hex string `"RRGGBB"` or
`"#RRGGBB"`, or `[r, g, b]` (three numbers 0–255); it reads back as `[r, g, b]` (#865).

```json
{"command": "styles.modify", "params": {"style": "Heading1",
  "chr": {"font": "Georgia", "size": 18, "bold": true, "color": "1B1611"},
  "para": {"spaceBefore": 12, "lineSpacing": {"rule": "multiple", "value": 1.15}, "keepNext": true}}}
```

### CharProps

| Field | Type | Values |
|---|---|---|
| `style` | string | character style id |
| `font` | string | font name |
| `size` | number | points |
| `bold`, `italic`, `strike`, `doubleStrike`, `caps`, `smallCaps`, `hidden`, `outline`, `shadow`, `emboss`, `engrave`, `noProof` | bool | |
| `underline` | string | `none`, `single`, `words`, `double`, `thick`, `dotted`, `dash`, `dotDash`, `dotDotDash`, `wave`, `doubleWave` |
| `underlineColor` | colour | |
| `color` | `"Auto"`, a colour, or `{"Rgb": colour}` | `Auto` (also `"auto"`) is black on light backgrounds, white on dark; read back as `"Auto"` or `{"Rgb": …}` (#865) |
| `highlight` | string | `none`, `yellow`, `brightGreen`, `turquoise`, `pink`, `blue`, `red`, `darkBlue`, `teal`, `green`, `violet`, `darkRed`, `darkYellow`, `gray50`, `gray25`, `black`, `white` |
| `shading` | colour | background fill |
| `border` | Border | character border; `"style": "none"` is explicitly no border |
| `vertAlign` | string | `baseline`, `superscript`, `subscript` |
| `spacing` | number | character spacing, points: positive expands, negative condenses |
| `scale` | number | horizontal scale, percent (100 = normal) |
| `position` | number | raised (positive) or lowered (negative), points |
| `kern` | number | kern fonts at or above this size, points; 0 = off |
| `textEffects` | object | WordArt `fill`, `outline`, `shadow`, `glow`, `reflection` (see `crates/doc/src/wordart.rs`) |
| `lang` | string | BCP 47 language tag (proofing) |
| `rtl` | bool | right-to-left run |
| `cs` | bool | format the whole run with the complex-script properties |
| `fontCs`, `fontEa` | string | complex-script font; East Asian font |
| `sizeCs` | number | complex-script size, points |
| `boldCs`, `italicCs` | bool | complex-script bold, italic |
| `langBidi` | string | BCP 47 language of complex-script text, e.g. `fa-IR` |
| `link` | string | hyperlink target: a URL, or `#bookmark` |
| `ins`, `del`, `fmtChange` | | Track Changes bookkeeping (revision indexes) |

`format.set` also applies `size`, `bold` and `italic` to `sizeCs`, `boldCs` and `italicCs` when
those aren't given; `styles.modify` sets only what it is given.

A **Border** is `{"style": …, "width": pt, "color": colour | null, "space": pt}` (`space` is
the distance from the text). Missing fields are `none`, 0, no colour and 0, so a border needs a
`width` above 0 to show. `style` is one of `none`, `single`, `double`, `dotted`, `dashed`,
`thick`, `triple`, `dotDash`, `wave`.

### ParaProps

| Field | Type | Values |
|---|---|---|
| `style` | string | paragraph style id |
| `align` | string | `left`, `center`, `right`, `justify`, `distribute` (`left` is the start edge: the right in a right-to-left paragraph) |
| `indentLeft`, `indentRight` | number | points |
| `indentFirst` | number | first-line indent, points; negative = hanging |
| `indentLeftChars`, `indentRightChars`, `indentFirstChars` | number | the same indents in characters; a non-zero value wins over the one in points, 0 cancels an inherited one |
| `spaceBefore`, `spaceAfter` | number | points |
| `lineSpacing` | object | `{"rule": "multiple", "value": 1.15}` (1 = single, 2 = double), `{"rule": "atLeast", "value": pt}`, `{"rule": "exactly", "value": pt}` |
| `contextualSpacing` | bool | ignore space before/after between paragraphs of the same style |
| `mirrorIndents` | bool | left and right indents swap on even pages |
| `keepNext`, `keepLines`, `pageBreakBefore`, `widowControl` | bool | |
| `outlineLevel` | integer | 0–8 = Level 1–9, 9 = body text |
| `numbering` | object | `{"num": n, "level": n}`, both required; `level` counts from 0; `num` 0 removes numbering a style gives |
| `tabs` | array | `[{"pos": pt, "align"?: "left\|center\|right\|decimal\|bar\|clear", "leader"?: "none\|dot\|hyphen\|underscore\|middleDot"}]`; replaces the inherited stops, `clear` removes an inherited one at `pos` |
| `shading` | colour | background fill |
| `borders` | object | `{"top", "left", "bottom", "right", "between"}`, each a Border (`between`: between paragraphs; `inside_v` is used by tables) |
| `suppressHyphens`, `suppressLineNumbers` | bool | |
| `bidi` | bool | right-to-left paragraph |
| `dropCap` | integer | lines to drop, 0 = none |
| `kinsoku`, `wordWrap`, `overflowPunct`, `autoSpaceDE`, `autoSpaceDN`, `snapToGrid` | bool | East Asian typography; unset = on |
| `topLinePunct` | bool | East Asian typography; unset = off |
| `numChange`, `fmtChange` | | Track Changes bookkeeping |

`para.set` also takes `"onPage": {"align"?: "left|center|right|justify|distribute", "left"?: pt,
"right"?: pt}`: the alignment and indents as seen on the page, which each selected paragraph turns
into its own start and end once `props` (a `bidi` in it, say) is applied. The Paragraph dialog sends
only the fields that changed this way, as one command and so one undo step.
