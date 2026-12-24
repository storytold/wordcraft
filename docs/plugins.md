# Add-ins (plugins)

> **Last reviewed:** 2026-12-01 · **Last updated:** 2026-12-01 · **Change:** minor (Office add-ins: manifest validation refuses non-GUID ids, a missing or unknown `<Permissions>`, no host, clear-text pages, a `DOCTYPE`, unknown entities and over 1 MiB; permissions bound each action — `ReadDocument` may move the selection, `Restricted` reads the selected text and settings, `WriteDocument` is write-only, `save()` needs document access; only the add-in's own page reaches the document; a sync the host never answers times out); previously trivial (the introduction says VBA runs through a macro add-in; `requires.features` lists all eight names; previously minor: protocol 2.2: documents carry an `id`, multi-line form fields, `text.insert {literal: true}`; previously minor: Office add-ins: `office.js` defused, function commands, colour names, more of the Word API; [officejs.md](officejs.md); previously minor: manifest 1.3: add-ins that require other add-ins, with version ranges; previously minor: protocol 2: the push channel, transports and live sessions; previously minor: protocol 1.2: dialogs WordCraft draws, opening local files, document events, `context.document`; previously minor: ribbon buttons that run macros: `macros/run` gets the button; previously minor: protocol 1.1: host requests, VBA macros through an add-in, the Developer tab's Code group; Office add-ins; previously major: first version: out-of-process add-ins, protocol 1, File › Options › Add-ins, install from GitHub) · **Target:** Microsoft Word (Microsoft 365) for Mac 16.113.4

An add-in adds **commands** that people and agents run, and can put them on the ribbon (a group
on a built-in tab, or a tab of its own) and in the right-click menu. It's a separate program,
written in any language, that WordCraft starts and talks to over its standard input and output.
This is WordCraft's equivalent of Word's add-ins (Office add-ins, COM add-ins). WordCraft itself
doesn't run VBA: a macro add-in does ([protocol 1.1](#protocol-11-asking-the-host-and-macros): the `macros` manifest key,
`developer.runMacro`).

Because an add-in runs in its own process, a crash, a hang or a bad answer fails its command,
never the document. The host's code is `crates/plugin`; the reference add-in is
`crates/plugin/src/bin/example_plugin.rs`.

**One add-in, several apps.** The manifest and the protocol are the ones GridCraft speaks, so one
add-in can serve both: `apps` names the apps it's for, `uiFor` gives each app its own ribbon and
menus, and `initialize` tells the add-in which app started it. GridCraft add-ins can also add
spreadsheet functions, which WordCraft lists and doesn't call. A test add-in written in Python
that works in both is [sirmmo/gridcraft-python-plugin](https://github.com/sirmmo/gridcraft-python-plugin).

## Installing an add-in

**From GitHub.** In **File › Options › Add-ins** (or **Insert › Add-ins › Get Add-ins**, or
**Developer › Add-ins**), type the repository's address in **Install from GitHub** and confirm.
WordCraft downloads it in the background, unpacks it into the add-ins folder of the settings (as
`<add-in id>/`, replacing an earlier install of the same add-in) and loads it. Agents and the CLI
use `plugins.install {"url": …, "dir": …}`. Addresses it understands:

| Address | Installs |
|---|---|
| `https://github.com/owner/repo` (or `github.com/owner/repo`, `owner/repo`) | The latest release; the default branch's source when there is no release |
| `…/releases/tag/v1.2.0` | That release |
| `…/tree/<branch, tag or commit>` | That source |

From a release, WordCraft takes the `.zip` asset built for this computer when there is one (see
[Publishing an add-in](#publishing-an-add-in-on-github)), else the release's source code. The
add-in is the folder in the zip that holds `plugin.json` (the shallowest one). Downloads are
limited to 256 MiB and 512 MiB unpacked; paths that would leave the add-in's folder and symbolic
links are skipped. GitHub allows 60 anonymous requests an hour per address; private repositories
can't be installed. `.craft-source.json` in the add-in's folder records where it came from, and
Options shows the repository. An add-in made only for other apps is refused.

**From a folder.** An add-in is a folder holding a `plugin.json` manifest and whatever the add-in
needs to run. WordCraft loads add-ins from:

1. each folder in `WORDCRAFT_PLUGIN_PATH` (separated like `PATH`);
2. `--plugin DIR` on the command line (`wordcraft` and every `wordcraft-cli` command; repeatable);
3. (desktop app only) the `plugins` folder in the settings folder: `~/.config/wordcraft/plugins`
   on Linux and BSD, `~/Library/Application Support/WordCraft/plugins` on macOS,
   `%APPDATA%\WordCraft\plugins` on Windows.

A folder holding `plugin.json` is one add-in. Otherwise, each of its subfolders that holds one is
an add-in. Loading only reads the manifest; the add-in's process starts the first time one of its
commands runs. **Load Add-in…** in Options loads one from its `plugin.json`.

**File › Options › Add-ins** lists the loaded add-ins with their version, author and status.
**Documentation** opens an add-in's web page (its `homepage`), **Deactivate** turns it off (it
stays listed, but its commands, ribbon buttons and menu items are gone and its process stops) and
**Activate** brings it back. WordCraft remembers which add-ins are off (`disabledPlugins` in the
editing preferences in `ui.json`). **Unload** removes it until the next start. The Add-ins dialog
(Insert › Add-ins › Get Add-ins, Developer › Add-ins) shows the same, with a button per command.

| Command | Params | Does |
|---|---|---|
| `plugins.list` (also `addins.get`) | `{}` | The loaded add-ins with their status, `state` (`loaded`, `running`, `failed`, `blocked`, `disabled`), `blockedBy`, `requires`, `requiredBy`, commands and ribbon and menu items |
| `plugins.load` | `{path, force?}` | Loads the add-in in a folder (or a manifest file). One with the same id is replaced; with a version outside the range a turned-on add-in requires, only with `force` |
| `plugins.install` | `{url (or github), dir?, version?, withRequirements?, force?}` | Installs the add-in in a GitHub repository into `dir` (default: the app's add-ins folder) and loads it. The result adds `release` and `missing`; see [Requirements](#requirements-manifest-13) |
| `plugins.installMissing` | `{id, dir?, force?}` | Installs the missing required add-ins of `id` that name `github` |
| `plugins.requirements` | `{id}` | `{id, satisfied, blockedBy, tree}`: what `id` needs and what's installed |
| `plugins.unload` | `{id}` | Unloads an add-in and stops its process (until the next start); `dependentsBlocked` lists the add-ins that needed it |
| `plugins.setEnabled` | `{id, enabled}` | Turns an add-in off or back on, and remembers it in the preferences; turning off reports `dependentsBlocked` |
| `plugins.openHomepage` | `{id}` | Opens the add-in's web page in the browser |
| `plugins.run` | `{plugin, command, params?}` | Runs an add-in command (one undoable step) |

```sh
cargo build -p wordcraft-plugin --bin wordcraft-example-plugin -p wordcraft-cli --bin wordcraft-cli
mkdir -p ~/addins/example
./target/debug/wordcraft-example-plugin --manifest > ~/addins/example/plugin.json
./target/debug/wordcraft-cli --plugin ~/addins/example run --cmd 'text.insert={"text":"quiet words"}' --cmd select.all \
  --cmd 'plugins.run={"plugin":"org.wordcraft.example","command":"upperCase"}' --save loud.docx
```

**Trust.** An add-in is a program running with your permissions, like any app you install.
Install add-ins only from people you trust; WordCraft doesn't sandbox them. While automation is
confined to folders (`wordcraft-cli mcp --automation-read-root … --automation-write-root …`),
agents can't load, install, run (`plugins.run`) or turn on add-ins: a program would reach past the
roots. Add-ins loaded with `--plugin` before that may still receive document events, but their
commands are refused.

## The manifest

```json
{
  "id": "org.example.style-tools",
  "name": "Style tools",
  "version": "1.2.0",
  "description": "Tidies spacing and quotes",
  "author": "Example Corp",
  "homepage": "https://example.org/style-tools",
  "apps": ["wordcraft", "gridcraft"],
  "run": {"command": "python3", "args": ["main.py"]},
  "commands": [
    {"id": "tidy", "label": "Tidy Up", "description": "Fixes double spaces and straight quotes", "params": "{quotes?: bool}"}
  ],
  "ui": {
    "menus": [{"menu": "cell", "command": "tidy"}]
  },
  "uiFor": {
    "wordcraft": {
      "ribbon": [
        {"tab": "Style Tools", "group": "Clean", "buttons": [
          {"command": "tidy", "icon": "clear"},
          {"command": "tidy", "label": "Spaces Only", "size": "small", "params": {"quotes": false}}
        ]},
        {"tab": "Review", "group": "Style Tools", "buttons": [{"command": "tidy", "icon": "clear"}]}
      ],
      "menus": [
        {"command": "tidy"},
        {"menu": "table", "command": "tidy", "label": "Tidy Cell"}
      ]
    }
  }
}
```

| Field | Meaning |
|---|---|
| `id` | Unique id: 1–128 letters, digits, `.`, `-`, `_`, starting with a letter or digit (it's also the add-in's folder). Reverse-domain style is recommended |
| `author`, `homepage` | Shown in Options › Add-ins. `homepage` is an `http://` or `https://` link to the add-in's documentation |
| `apps` | The apps the add-in is for (`wordcraft`, `gridcraft`; any case). Left out: any app |
| `run.command`, `run.args` | The program to start. A command containing `/` or `\` is relative to the add-in folder; a bare name is looked up on `PATH`. It runs in the add-in folder, with `WORDCRAFT_PLUGIN_DIR`, `CRAFT_PLUGIN_DIR` (the folder), `CRAFT_HOST` (`wordcraft`) and `WORDCRAFT_VERSION` set |
| `commands[]` | `id` (unique in the add-in), `label`, `description`, `params` (documentation) |
| `functions[]` | Spreadsheet functions, for GridCraft. WordCraft ignores them |
| `ui` | Ribbon groups and menu items, for every app the add-in serves… |
| `uiFor.<app>` | …or for one app: `uiFor.wordcraft` is used instead of `ui` when it's there |
| `ui.ribbon[]` | A group of buttons: `tab`, `group`, `buttons`. A built-in tab's English name (`Home`, `Insert`, `Draw`, `Design`, `Layout`, `References`, `Mailings`, `Review`, `View`, `Developer`, `Help`) adds the group at the end of that tab; any other name makes a new tab after the built-in ones, shared by the add-ins that name it |
| `buttons[]` | `command` (one of the add-in's `commands[].id`), `label` and `tooltip` (default: the command's label and description), `icon`, `size` (`large`, the default, or `small`: stacked three high), `params` (passed to the command) |
| `events` | The document events the add-in hears (protocol 1.2): `documentOpened`, `documentSaved`, `documentClosed`. Names WordCraft doesn't know are ignored; at most 64 |
| `ui.menus[]` | A right-click menu item: `menu` (`text`, the default, always shown; `table` in a table; `picture` with a picture, shape or text box selected), `command`, `label`, `params`. Items go at the end of the menu, after a separator |
| `requires.apps` | Manifest 1.3. Per app id, the app versions the add-in works with (`{"wordcraft": ">=0.7.0"}`); an app missing from the map isn't constrained. See [Requirements](#requirements-manifest-13) |
| `requires.protocol` | The plugin protocol versions it needs (`">=1.2"`), checked against `host.protocol` (`"2.2"`) |
| `requires.features` | Names from `host.features` (`dialogs`, `open`, `events`, `document`, `push`, `collab`, `multiline`, `literalValues`) that must all be present |
| `requires.addins[]` | Other add-ins it needs: `id`, `version` (a range; default `*`), `github` (`owner/repo` to install it from), `optional` (default false), `why` (shown to the person, at most 200 characters). At most 32 |

Icons are named from WordCraft's own icon set (`crates/ui-egui/src/icons.rs`), for example
`addins` (the default), `case`, `clear`, `wordCount`, `comment`, `link`, `table`, `picture`,
`find`, `replace`, `spelling`, `translate`, `bookmark`, `pencil`. An unknown name shows its first
letter in a tile. Add-ins can't ship their own icon images yet. Labels are at most 64 characters.
Add-in labels show as written (they aren't translated).

## Protocol (version 1)

JSON-RPC 2.0, **one JSON message per line**, UTF-8. WordCraft writes requests to the add-in's
standard input; the add-in writes one response per request to standard output. Lines on standard
output that aren't JSON are logged and ignored. Standard error goes to WordCraft's log. The add-in
exits when its standard input closes, or when it receives the `shutdown` notification.

### `initialize`

Sent once, after the process starts. Answer within 10 s with any result, for example
`{"protocolVersion": 1}`.

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"host":{"id":"wordcraft","name":"WordCraft","version":"0.6.1"},"plugin":{"id":"org.example.style-tools","dir":"/home/me/addins/style-tools"}}}
```

`host.id` says which app started the add-in, so one add-in can answer each app with its own
commands.

Since manifest 1.3, `host.protocol` is the protocol version as text (`"2.2"`, what
`requires.protocol` is checked against), and `addins` lists every installed add-in as
`{id, version, enabled}` (`enabled`: turned on, not blocked and not failed), so an add-in can adapt
to the optional ones it found.

### `commands/run`

```json
{"jsonrpc":"2.0","id":2,"method":"commands/run","params":{"command":"tidy","params":{},
  "context":{"document":{"name":"Report.docx","path":"/home/me/Report.docx","title":"Q3 report","words":1532},
             "selection":{"text":"two  spaces","empty":false,"truncated":false,"inTable":false,"anchor":{…},"focus":{…}},
             "paragraph":{"text":"It has two  spaces.","truncated":false}}}}
{"jsonrpc":"2.0","id":2,"result":{"commands":[{"command":"text.insert","params":{"text":"two spaces","raw":true}}],"message":"Fixed 1 space","result":{"any":"json"}}}
```

`context.selection.text` and `context.paragraph.text` (the paragraph the caret is in) are cut at
100,000 characters (`truncated`). The add-in answers with engine commands to run: the same
commands the CLI, MCP and control channel use (see `wordcraft-cli commands`), except `plugins.*`,
file writes (`file.save`, `file.saveAs`, `file.saveTemplate`) and undo history (`edit.undo`,
`edit.redo`, `edit.repeat`, macros). `text.insert` replaces the
selection; `"raw": true` types the text without AutoCorrect. WordCraft runs the commands in
order, as **one undoable step**: if any fails, the document goes back to how it was and the error
is shown. Repeat and a recorded macro repeat the add-in command, not its parts. `message` is shown
in the status bar, and `result` is passed back to the caller of `plugins.run`. A command is
limited to 60 s without a host request or notification (the inactivity timer resets after each
host request or notification, including `host/log`; it is not a total-duration limit).

### Errors and failures

- An answer `{"error": {"code": …, "message": "…"}}` fails the command with that message. The
  process keeps running.
- A command that times out, a process that exits, or broken output fails the command. The process
  is stopped and started again on the next command.
- After 3 such failures the add-in is marked `failed` and its commands fail until it's reloaded,
  or turned off and on.

### Writing an add-in

Any language that reads and writes lines works. A complete Python add-in with one command:

```python
import json, sys

for line in sys.stdin:
    msg = json.loads(line)
    if "id" not in msg:          # notifications: shutdown
        break
    method, params = msg["method"], msg.get("params", {})
    if method == "initialize":
        reply = {"result": {"protocolVersion": 1}}
    elif method == "commands/run" and params["command"] == "shout":
        text = params["context"]["selection"]["text"]
        reply = {"result": {"commands": [{"command": "text.insert", "params": {"text": text.upper(), "raw": True}}]}}
    else:
        reply = {"error": {"code": -32601, "message": "unknown"}}
    print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], **reply}), flush=True)
```

```json
{"id": "org.example.shout", "name": "Shout", "apps": ["wordcraft"], "run": {"command": "python3", "args": ["plugin.py"]},
 "commands": [{"id": "shout", "label": "Shout"}],
 "ui": {"menus": [{"command": "shout"}]}}
```

## Protocol 1.1: asking the host, and macros

The same protocol as GridCraft and DeckCraft. While WordCraft waits for an answer to one of its
requests (`commands/run`, `macros/*`), the add-in may send requests of its own; WordCraft answers
them, then goes on waiting:

| Request | Answer |
|---|---|
| `host/sync {actions}` | `{results}`: the same actions as an Office add-in's `context.sync()` (below), on the open document; an error's `data` is `{code, action}`, and a failed sync changes nothing |
| `host/vbaProject/get {}` | `{base64}`: the document's `word/vbaProject.bin`, or `null` |
| `host/vbaProject/set {base64}` | `{}`: replaces it (at most 64 MiB; signatures over the old one are dropped) |
| `host/message {text}` | `{result: 1}`: shown in the status bar |
| `host/log {text}` | `{}`: written to the log |

What the add-in changes this way is part of the running command's one undo step.

**Macros.** An add-in that declares `"macros": {"language": "VBA"}` (craft-vba,
[sirmmo/craft-vba](https://github.com/sirmmo/craft-vba)) runs the document's VBA. With one
loaded, the Developer tab gets a **Code** group: Visual Basic (the code modules in an editor),
Macros (run, edit, create), Record Macro (WordCraft records the commands, the add-in writes them
as VBA) and Macro Security. The add-in answers `macros/list`, `macros/run {name, control?}`,
`macros/modules`, `macros/saveModule {name, source}`, `macros/deleteModule {name}`,
`macros/record {steps}`. Commands: `developer.macros`, `developer.runMacro`, `developer.modules`,
`developer.saveModule`, `developer.deleteModule`, `developer.recordMacro`,
`developer.enableMacros`, `developer.macroSecurity`. A macro is one undo step; a run-time error
takes back everything it did. WordCraft's own recorded command macros (View › Macros) are separate.

**Macro security** (Developer › Macro Security): `prompt`, the default, runs a document's macros
once the user clicked **Enable Content** in the bar a document with macros opens with; `disable`
runs none; `enable` runs all. Agents and the CLI are bound by the same setting. A document with
macros saved as `.docx` (`.dotx`) is saved as `.docm` (`.dotm`).

**Ribbon buttons** (Developer › Code › Ribbon Buttons, or Add to Ribbon… in the Macros window):
buttons that run the document's macros, on a built-in tab (Home, Insert, Design, Layout,
References, Mailings, Review, View, Developer) or a tab of the document's own (Macros by default).
They are saved with the document as Word's ribbon part (`customUI/customUI14.xml`), so Word shows
them too, and a document made in Word brings its buttons along. A ribbon that holds more than
tabs, groups and buttons (pictures of its own, menus, `onLoad`) is kept unchanged: its buttons show
and run but can't be edited. The buttons show whether or not a macro add-in is loaded; a click
runs the macro under Macro Security like any other. A button runs its macro as Word does, with
the button: `macros/run` gets `control: {id, tag}`, which a VBA add-in passes as the
`IRibbonControl` argument (`Sub Go(control As IRibbonControl)`); a macro without parameters runs as
it is. Commands (the same ids, params and results as GridCraft's): `developer.ribbon`,
`developer.addRibbonButton {macro, label?, tab?, group?, image?, large?, screentip?, tag?}`,
`developer.editRibbonButton {id, …}`, `developer.removeRibbonButton {id}` (adding, editing and
removing are undoable), `developer.pressRibbonButton {id}`. `ui.dialog {name: "ribbonButtons",
macro?}` opens the window with a macro picked.

## Protocol 1.2: dialogs, opening files, document events

The same in GridCraft, WordCraft and DeckCraft (the contract craft-nextcloud is written against).
It adds to 1.1 and changes nothing that exists; `protocolVersion` stays `1`.

**Detection.** `initialize`'s `host` gains `features`: `["dialogs", "open", "events", "document"]`,
and `language`, the interface language as a BCP 47 tag (`it`, `pt-br`, `zh-hans`…; English is
`en`). An add-in checks for a feature before relying on it.

**`context.document`.** `commands/run`'s `context.document` and `macros/run`'s
`context.document` (new) hold `path` (the file the document was opened from or last saved to,
`null` for a new document never saved), `name` (its file name), `dirty` (unsaved changes), and,
as before for commands, `title` and `words`.

**`open`.** A command's answer may hold `{"open": {"path", "label"?, "readOnly"?}}`. The path
must be absolute, be a regular file and have an extension WordCraft opens (`.docx`, `.docm`,
`.dotx`, `.dotm`, `.doc`, `.dot`, `.odt`, `.rtf`, `.txt`, `.md`, `.html`, `.tex`, `.xml`,
`.json`…); otherwise the command fails with a message and its step is taken back. Run from the
interface (a ribbon button, a menu item, a dialog's button), WordCraft opens the file after the
step exactly as File › Open does: in the window, asking first about unsaved changes, with a
password prompt for an encrypted file. `label` (at most 200 characters) is shown as the document's
location: in File › Info (the file's path as its tooltip) and in the title's tooltip; it goes
when the document is saved elsewhere. `readOnly` is ignored: WordCraft has no read-only opening.
Agents and scripts can do the same with `file.open {"path", "label"}`.

**`dialog`.** A command's answer may hold a `dialog`, which WordCraft draws itself, with its own
widgets and theme, after the step. Nothing waits: the add-in has already answered. What the user
does runs another of the add-in's commands, as `plugins.run` does, and its answer may bring
another dialog (dialogs chain), an `open`, a `message` or commands.

```json
"dialog": {
  "title": "Open from Nextcloud", "kind": "list", "prompt": "Documents",
  "items": [{"id": "/Documents/Reports", "label": "Reports", "detail": "Folder", "icon": "folder"},
            {"id": "/Documents/Notes.docx", "label": "Notes.docx", "detail": "12 KB", "icon": "file"}],
  "command": "browse", "params": {"account": "me@cloud.example"}, "okLabel": "Open",
  "buttons": [{"label": "Up", "command": "browse", "params": {"path": "/"}}]
}
```

| Kind | Shows | OK runs `command` with `params` plus |
|---|---|---|
| `list` | `items` (at most 10,000; `id` at most 4,096 characters, `label` and `detail` at most 256), each with its icon (WordCraft's icon names, as for ribbon buttons; unknown names get a file icon), label and detail. A filter box (by label) when there are more than 20. `"multi": true` allows several | `"id"`: the selected item (`"ids": [...]` with `multi`). A double-click runs OK on that item; OK waits for a selection |
| `form` | `fields` (at most 16): `{id, label, value?, kind?}`, `kind` `text` (default), `secret` (a password box), `number`, `checkbox` (`value` true or false), `choice` (`options: [{id, label}]`, `value` an option's id) | `"fields": {"<id>": value}`: text, a number (or `null` when empty), true or false, the option's id. A number field that isn't a number is said so in the dialog and nothing runs |
| `message` | `prompt` (several lines, at most 4,000 characters) | `params` alone; without `command`, OK just closes |

Every kind: `title` (at most 200; empty shows the add-in's name), `prompt` (text above the
content), `okLabel` (default WordCraft's own "OK") and up to 4 `buttons` `{label, command,
params?}`, shown left of OK, running their command with their own `params` plus the selected
`id`/`ids` (for a list, when something is selected) or `fields` (for a form). Cancel, Escape and
the window's close button just close. A step that fails keeps the dialog open with its error. The
add-in's words show as given: it translates them (`host.language` says into what). Anything over a
limit is cut; a malformed dialog, or one whose OK or buttons run a command the add-in doesn't
declare in `commands`, fails the command with a message. Run by a script (`plugins.run` from the
CLI, MCP or the control channel), nothing is opened or shown: the result holds `open` and
`dialog`, checked and bounded, for the caller to act on.

A command that changes nothing (a dialog's step that only answers with the next dialog) makes no
undo step and leaves the document as saved as it was.

One answer may combine fields: `open` with a `message` (the file opens and the message shows in
the status bar), a `dialog` with `result` and `message`, commands with either.

**Document events.** An add-in whose manifest declares `events` gets these requests, after the
fact:

| Request | Params | When |
|---|---|---|
| `events/documentOpened` | `{path, name}` | A document was opened from a local file: File › Open, Recent, a file dropped on the window, an add-in's `open`, `file.open` from a script (not one opened from bytes, on the web) |
| `events/documentSaved` | `{path, name, format}` | Save or Save As to a local file succeeded (`format`: the file's extension, lower case). Not AutoSave's writes or recovery copies (`file.save {"autosave": true}` tells no one) |
| `events/documentClosed` | `{path, name}` | A document that has a file is closed (File › Close, `file.closeDocument`), or the app quits with it open. File › Open and New open another document beside it, so they close nothing |

`path` is absolute. The answer is `{}` or `{"message": "Uploaded to Nextcloud"}`; WordCraft shows
the message in its status bar, and an error answer as an error there, naming the add-in.
`documentOpened` and `documentSaved` time out after 30 s, `documentClosed` after 5 s; the time is
the whole time, host requests or not. Events go to each add-in on a thread of their own: the save,
open or close never waits for them and never fails because of them. Quitting waits at most 5 s for
`documentClosed`. An event is never part of an undo step; a timeout or crash counts as one of the
add-in's failures (three and it stops). During an event an add-in may send `host/log` and
`host/message`; `host/sync` (and `host/vbaProject/*`) is refused with `AccessDenied` (the error's
`data.code`): events are notifications, not edits.

## Protocol 2: the push channel and live sessions

The same in GridCraft, WordCraft and DeckCraft, normative in
[craft plugin protocol 2](https://github.com/sirmmo/craft-collab/blob/main/docs/protocol-2.md)
(version 2.0.1). It adds to 1, 1.1 and 1.2 and changes nothing in them; `protocolVersion` stays
`1` and an add-in checks `host.features`.

**Push channel.** WordCraft reads every running add-in's standard output all the time. An add-in
may write at any moment: notifications (no `id`), and requests with its own ids to the *anytime*
methods (`collab/snapshot`, `host/log`), which WordCraft answers asynchronously from its main
loop. WordCraft may send the add-in notifications at any time, interleaved with its own requests,
so an add-in must read standard input continuously and match answers by `id`. Lines may be 64
MiB; notifications never count as failures (a malformed one is dropped); an add-in sending more
than 1,000 messages a second for 5 s is stopped and marked failed. `host/…` requests an add-in
sends while WordCraft waits for one of its answers are still answered there (protocol 1.1).

**Detection.** `host.features` adds `"push"` and `"collab"`, and `host.collab` is
`{"formats": ["yjs-v1"], "app": "wordcraft", "schema": 1, "encryption": ["aes-256-gcm"]}`.

**Transports.** An add-in whose manifest declares `"collab": {"transport": "mqtt", "label": "Live
(MQTT)"}` is a co-editing transport: it moves a live session's bytes between people and knows
nothing about documents. Its command's answer may carry `"collab": {"join": {room, mode, user,
role, key?, path?, title?}}`; run from the interface, WordCraft joins that room (`collab.join`);
`plugins.run` returns it to a script as `collab.join`, with the invitation from `result.link`
added. The Share dialog (Share on the tab strip) runs a transport's `share` command (`{name, color, encrypt}`)
or `join` command (`{link, name, color}`), the conventions craft-collab's conformance checker
uses. The `collab/*` messages, rooms, encryption and limits are protocol 2's; WordCraft's shared
document (schema 1) and behaviour are in [collab.md](collab.md).

## Protocol 2.2: document ids, multi-line fields, literal text

The same in GridCraft, WordCraft and DeckCraft, normative in
[craft plugin protocol 2.2](https://github.com/sirmmo/craft-collab/blob/main/docs/protocol-2.2.md).
It adds to 2.0 and 2.1 and changes nothing that exists. `host.protocol` is `"2.2"`; WordCraft
lists in `host.features` exactly the additions it implements: `multiline` and `literalValues`.

**The document `id`.** `context.document` (`commands/run`, `macros/run`) and the params of
`events/documentOpened`, `documentSaved` and `documentClosed` carry `id`, an opaque text
(`"doc-3"`; compare it, don't parse it). It stays the same for the document while WordCraft runs,
saved, renamed by Save As or not, and is never reused for another document, in any window. Each
open document has its own (File › New and File › Open open another one beside it; a mail merge's
result or a recovered document gets a new one too); `documentClosed` carries the closed
document's id, whichever document is active. It isn't saved
in the file: key lasting trust on `path`, and on `id` for the session.

**Multi-line fields (`multiline`).** A form's `text` field with `"multiline": true` is a multi-line
editor: Enter starts a new line instead of pressing OK, and it scrolls past its height.
`"code": true` makes it monospace with Tab indenting, and implies `multiline`. `rows` is its height
in lines (2–30, default 8). Its value may hold 200,000 characters (a one-line field 100,000); the
dialog gets wider for it. Other field kinds ignore the keys (a password box stays on one line);
keys of the wrong type make the dialog malformed.

```json
{"id": "code", "label": "R code", "value": "m <- lm(y ~ x)\nsummary(m)", "multiline": true, "code": true, "rows": 10}
```

**Literal text (`literalValues`).** `text.insert {text, literal: true}` puts the text in exactly as
given: no smart quotes, AutoCorrect or AutoFormat as you type (lists from `1. ` or `* `, dashes
from `--`), and paragraph breaks (`\r`) separate paragraphs as pasted text does rather than as
Enter presses, so an empty list item doesn't end the list. `raw: true` (already there) skips the
automatic changes the same way. Without either, `text.insert` types as the keyboard does.

**Not applicable.** `functionDocument`, `openedBeforeCalc`, `emptyResult` and `invalidate` concern
formula functions, which only GridCraft has (WordCraft's table formulas and fields never call an
add-in), so WordCraft doesn't list them. `documentOpened` keeps protocol 1.2's timing: sent after
the document opened, never holding it up. `host/functions/invalidate` is answered as an unknown
method (`-32601`), during a command, an event or on the push channel.

## Office add-ins

An Office add-in's `manifest.xml` (`<Host Name="Document"/>`, `https://` pages) loads as the
add-in `office.<its Id>`: its default task pane is the command `taskpane`, and each add-in command
(buttons on Office tabs — `TabHome`, `TabInsert`, `TabDraw`, `TabDesign`, `TabPageLayoutWord`,
`TabReferences`, `TabMailings`, `TabReview`, `TabView`, `TabDeveloper`, `TabHelp` — or custom tabs,
menus, the text right-click menu `ContextMenuText`) is a command of its own. Its `<Permissions>`
bound what the page may do: `Restricted` has settings and the selected text, `ReadDocument` reads
the document and may move the selection, `WriteDocument` writes without reading, and
`ReadWriteDocument` does both; a write outside the permission fails the whole sync before the
document changes ([officejs.md](officejs.md#security) has the table).

The manifest is validated before the add-in is listed: `<Id>` must be a GUID (8-4-4-4-12
hexadecimal digits, braces allowed), `<Permissions>` must be present and one of Office's values,
`<Hosts>` must name at least one host, a `<SourceLocation>` or command page that is present must be
`https://`, and a manifest over 1 MiB is refused. The parser refuses a `DOCTYPE` and an entity it
doesn't know (both would change what the manifest means), and keeps only `https` `<AppDomain>`s.
Those domains bound where the page may navigate. Document messages are trusted by **origin**, not
by page path: any HTTPS page on the task pane's origin (or, for a function command, on that
function file's origin) can send them, so the whole origin of each page must be trusted.

The task pane is the system web view (WKWebView on macOS, WebView2 on Windows) over a right-hand
panel (`apps/wordcraft/src/office_web.rs`). Before the page's scripts run it gets
`crates/office-js/bootstrap.js` (the one hand-written script, as in the other craft apps) and
WordCraft's own Office.js built to wasm (`cargo xtask office-js`; the macOS package carries it in
`Resources/office-js`, or set `WORDCRAFT_OFFICE_JS`). Microsoft's `office.js` is never read or
shipped, and a page that loads it from Microsoft's CDN gets it defused before it runs, with
`Office` and `Word` globals no script can replace. Each `context.sync()` becomes one `office.sync`
command: one undo step, all or nothing (a sync that only reads makes none). Function commands
(`ExecuteFunction`) run in the add-in's function file once it has loaded, through
`Office.actions.associate`, and WordCraft waits for `event.completed()`. The whole story, with
what's covered and what isn't: [officejs.md](officejs.md).

**Objects** (Word JavaScript API; reported as WordApi 1.3, with only these objects):

| Object | Properties | Methods |
|---|---|---|
| `document` | `body`, `properties` | `getSelection()`, `save()` |
| `DocumentProperties` | `title`, `subject`, `author`, `keywords`, `comments` | |
| `Body` | `text` (r), `style`, `paragraphs`, `font` | `getRange(Whole/Start/End)`, `insertText(text, Start/End/Replace)`, `insertParagraph(text, Start/End)`, `insertBreak(type, Start/End)`, `clear()`, `search(text, {matchCase, matchWholeWord})` |
| `ParagraphCollection` | `items` | `getFirst()`, `getLast()` |
| `Paragraph` | `text` (r), `style`, `styleBuiltIn`, `alignment`, `firstLineIndent`, `leftIndent`, `rightIndent`, `lineSpacing`, `spaceAfter`, `spaceBefore`, `isListItem` (r), `font` | `getRange()`, `getNext()`, `getPrevious()`, `insertText`, `insertParagraph(text, Before/After)`, `insertBreak(type, Before/After)`, `delete()`, `select()` |
| `Range` | `text` (r), `isEmpty` (r), `style`, `font`, `paragraphs` | `insertText(text, Start/End/Before/After/Replace)`, `insertParagraph`, `insertBreak(type, Before/After)`, `delete()`, `select(Select/Start/End)` |
| `Font` | `bold`, `italic`, `underline`, `size`, `name`, `color`, `highlightColor`, `strikeThrough`, `doubleStrikeThrough`, `subscript`, `superscript` (`null` when the text is mixed) | |

Every object also has `set({...})`. Colours are `#RRGGBB` or CSS colour names (`"blue"`).

The common API: `Office.onReady`, `Office.initialize`, `Office.actions.associate`,
`getSelectedDataAsync`/`setSelectedDataAsync` (text), `settings` (kept per open document until it
closes), `requirements.isSetSupported`, `addHandlerAsync` for `DocumentSelectionChanged` (other
events fail with `NotSupported`), the common enums (`EventType`, `Index`, `GoToType`, …).

Word's API has no ids for paragraphs and ranges; WordCraft hands out opaque ones (`p:<path>`,
`r:<path>:<from>-<path>:<to>`), kept right across the edits of one sync and good until the
document's structure changes after it.

**Requirements.** The manifest's `<Requirements>` are checked when the add-in loads, against the
requirement sets and methods WordCraft's Office.js reports: WordApi 1.3, Settings, Selection,
TextCoercion, DocumentEvents and AddinCommands 1.1; `Document.getSelectedDataAsync`, `Document.setSelectedDataAsync`,
`Settings.get`, `set`, `remove`, `saveAsync` (one table, `wordcraft_plugin::office::API_SETS` and
`API_METHODS`; a test keeps it equal to the one `isSetSupported` answers from). `<Sets>` lists
`<Set Name="WordApi" MinVersion="1.3"/>`; a set without `MinVersion` takes the
`<Sets DefaultMinVersion="…">` (else 1.1). `<Methods>` lists `<Method Name="…"/>`. An unmet one
makes the add-in **blocked** ([Requirements](#requirements-manifest-13)): it stays listed in
File › Options › Add-ins with the reason ("Needs WordApi 1.9; WordCraft supports up to 1.3",
"Needs ExcelApi 1.1, which WordCraft doesn't support"), and its buttons and menu items are absent,
instead of failing at its first call.

**Not yet:** content controls, inline pictures, tables, lists, sections, headers and footers,
HTML/OOXML in and out, events other than the selection's, dialogs, shared runtimes and keyboard
shortcuts, custom properties, a web view on Linux.

## Requirements (manifest 1.3)

An add-in can say which other add-ins it needs, in which versions, and which app versions and
protocol features. WordCraft checks this before starting it, says what's missing, and offers to
install it. The contract is shared with GridCraft and DeckCraft:
[Craft plugin manifests 1.3](https://github.com/sirmmo/craft-collab/blob/main/docs/plugin-requirements.md).

```json
{
  "id": "org.example.reports",
  "version": "1.4.0",
  "requires": {
    "apps": {"wordcraft": ">=0.7.0", "gridcraft": ">=0.7.0"},
    "protocol": ">=1.2",
    "features": ["dialogs", "events"],
    "addins": [
      {"id": "org.craft.vba", "version": "^0.1.4", "github": "sirmmo/craft-vba", "why": "Runs the report macros"},
      {"id": "org.craft.mqtt", "version": ">=0.1, <0.3", "github": "sirmmo/craft-collab", "optional": true, "why": "Live editing"}
    ]
  }
}
```

**Versions** are `MAJOR.MINOR.PATCH`; missing parts are 0, a pre-release (`1.0.0-beta.1`) sorts
before its release, `+build` is ignored, and an Office add-in's `1.0.0.0` compares on its first
three parts. **Ranges** are Cargo's: comma-separated comparators that must all hold. `^1.2.3` (also
a bare `1.2.3`) is `>=1.2.3, <2.0.0`, and for 0.x `^0.1.4` is `>=0.1.4, <0.2.0`; `~1.2.3` is
`>=1.2.3, <1.3.0`; `>=`, `>`, `<=`, `<`, `=` take a full or partial version (`>=0.1` is `>=0.1.0`;
as in Cargo, `=1.2` and `<=1.2` mean `1.2.*`, `>1.2` means `>=1.3.0`); `1.*` and `1.2.*` are
wildcards; `*` or nothing is any version, pre-releases included. Otherwise a pre-release only
matches a comparator that names a pre-release of the same version (`>=1.0.0-rc.1`). For the
protocol write `>=1.2`: Cargo's `^1.2` leaves out 2.0. Ranges are at most 128 characters.

**Blocked.** Whenever the add-ins change (start-up, install, `plugins.load`, turning one on or
off, unloading, one failing for good), WordCraft resolves them all together. An add-in is
**blocked**, with its reasons in `blockedBy` and in Options › Add-ins, when:

| `kind` | When | Message |
|---|---|---|
| `app` | `requires.apps.wordcraft` doesn't match this version | Needs WordCraft 0.8 or later (this is 0.7.0) |
| `protocol` | `requires.protocol` doesn't match `host.protocol` | Needs plugin protocol 3.0 or later (this WordCraft has 2.0) |
| `feature` | A name in `requires.features` isn't in `host.features`; an Office add-in's requirement set or method isn't supported | Needs `x`, which this WordCraft doesn't have |
| `addin` | A required (not optional) add-in isn't installed, is turned off, failed, is blocked itself, or its version is out of range | Needs craft-vba ^0.1.4 (installed: 0.1.3) |
| `cycle` | Required add-ins need each other | Requirement cycle: Reports → craft-vba → Reports |
| `depth` | The chain of required add-ins below it is more than 8 deep | Its required add-ins go 9 deep (at most 8) |
| `range` | A range in its manifest doesn't parse | Its manifest's requirement for craft-vba (`soon`) isn't a version range |

A blocked add-in isn't started; its commands, ribbon groups and menu items, its macros, document
events and live-session transport are absent, as for an add-in that's turned off. Installing what
it needs unblocks it at once, without restarting. Optional add-ins never block. Required add-ins
start before the add-ins that need them.

**Turning off or unloading** an add-in others need asks first in Options › Add-ins and the
Add-ins dialog ("Reports needs craft-vba. Turn both off?"). Programmatically it just happens: the
add-ins that needed it are blocked, and the result's `dependentsBlocked` lists them. **Installing
or updating** an add-in to a version a turned-on add-in's range doesn't accept asks first
("Reports needs craft-vba ^0.1.4; 0.2.0 doesn't match. Install craft-vba 0.2.0 anyway?");
programmatically (`plugins.install`, `plugins.load`) it fails unless `force: true`, and then that
add-in is blocked.

**Installing what's missing.** After installing an add-in from GitHub, WordCraft offers its
missing or out-of-range required add-ins that name `github` ("Reports needs craft-vba ^0.1.4 (Runs
the report macros). Install it too?"), ticked; optional ones are offered unticked. For each it
takes **the newest release whose tag is a version in range** (`v0.1.5` or `0.1.5`; drafts are
skipped, and so are pre-releases unless the range names one; the newest 100 releases are looked
at), not just the latest, and says which. What they need in turn is offered next. A blocked add-in
whose missing add-ins name `github` shows **Install Missing** in Options › Add-ins and the Add-ins
dialog.

| Command | Does |
|---|---|
| `plugins.install {url, withRequirements?, force?, version?}` | `withRequirements` (default false here; the interface always asks) also installs the missing required add-ins that name `github`, with `installed` and `failed` in the result. The result always lists `missing` (`[{id, name, version, github?, optional, why, installed?}]`) for the caller to install. `version`, a range, picks the newest release in it |
| `plugins.installMissing {id, force?}` | Installs `id`'s missing required add-ins that name `github`, then theirs (at most 8 deep, 64 in all): `{installed: [{id, name, version, release}], failed: [{id, error}], missing, satisfied}` |
| `plugins.requirements {id}` | `{id, satisfied, blockedBy, tree: [{id, name, need, have, state, optional, why, github, children}]}`; `state` is `missing` for an add-in that isn't installed |
| `plugins.list` | Per add-in: `state` (`blocked` among `loaded`, `running`, `failed`, `disabled`), `blockedBy: [{id?, kind, need, have?, message}]`, `requires` (the manifest's), `requiredBy` (the ids of the add-ins that need it) |

## Publishing an add-in on GitHub

Put `plugin.json` at the root of the repository (or in one folder of it). An add-in written in a
scripting language (`"run": {"command": "python3", "args": ["main.py"]}`) needs nothing more:
WordCraft installs the source.

A compiled add-in attaches one `.zip` per platform to each GitHub release, holding `plugin.json`
and the program (`"run": {"command": "./my-addin"}`; on Windows `./my-addin.exe`). Name each zip
after its platform and architecture, separated by `-`, `.` or `+`:

| Platform | Words WordCraft recognises |
|---|---|
| macOS | `macos`, `darwin`, `mac`, `osx`, `apple`; `universal` for both architectures |
| Windows | `windows`, `win`, `win64`, `win32` |
| Linux | `linux` |
| FreeBSD | `freebsd` |
| Apple silicon, ARM | `aarch64`, `arm64` |
| Intel, AMD | `x86_64`, `x64`, `amd64` |

For example `style-tools-1.2.0-macos-aarch64.zip`, `style-tools-1.2.0-windows-x64.zip`. A zip
naming no platform is used on every platform that has no zip of its own. Executable permissions
in the zip are kept.

## Limits and next steps

- Commands are synchronous: the window waits while an add-in works, limited by a 60 s inactivity
  timeout that resets after each host request or notification, including `host/log` (not a
  total-duration limit).
- Add-ins show dialogs WordCraft draws (protocol 1.2: lists, forms, messages; no HTML), not
  panes of their own (Office add-ins can: their task panes). They hear documents open, save and
  close, not typing or the selection changing. A command sees the selection and the caret's
  paragraph in its context, and the whole document through `host/sync` (protocol 1.1); an event
  sees only the file.
- Installed add-ins aren't updated automatically (no update check); install again to update. There's no Uninstall
  button yet: unload the add-in and delete its folder.
- Ribbon groups go at the end of a tab; add-ins can't place them between built-in groups, add
  drop-downs or toggles, or ship their own icons yet.
- The web app can't start processes, so add-ins need the desktop app or the CLI.
- COM add-ins don't run; documents that use them keep their data. Office add-ins run with the
  subset of the Word JavaScript API above; VBA runs through a macro add-in (craft-vba).

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-01 | minor | Office add-ins: strict manifest validation (GUID ids, required and known permissions, a host, `https` pages, DOCTYPE and unknown entities refused, 1 MiB cap, `https`-only `<AppDomain>`s); permissions bound each action (`select()` with `ReadDocument`, selected text and settings with `Restricted`, `WriteDocument` write-only, `save()` needs document access); only the add-in's own origin reaches the document; a sync the host never answers fails with `Timeout` |
| 2026-11-04 | trivial | The introduction no longer says VBA is out of scope (it runs through a macro add-in); `requires.features` lists `multiline` and `literalValues` too |
| 2026-10-16 | minor | Protocol 2.2 (shared, craft-collab `docs/protocol-2.2.md`): `host.protocol` `"2.2"`; `id` in `context.document` and the document events; multi-line and code form fields (`multiline`); `text.insert {literal: true}` (`literalValues`); the formula-function features don't apply |
| 2026-10-15 | minor | Office add-ins ([officejs.md](officejs.md)): Microsoft's `office.js` defused in the page and the globals made irreplaceable; function commands run end to end (`Office.actions.associate`, the control id as `event.source.id`, `event.completed()`, a 5-minute limit); CSS colour names; `set()`, `insertBreak`, strikethrough and sub/superscript; `DocumentSelectionChanged`; common-API enums; late `Office.initialize` |
| 2026-10-15 | minor | Manifest 1.3 (shared with GridCraft and DeckCraft): `requires` (apps, protocol, features, other add-ins with Cargo-style version ranges), blocked add-ins (`state`, `blockedBy`, `requiredBy`), start order, `host.protocol` and `addins` in `initialize`, `plugins.requirements`, `plugins.installMissing`, `plugins.install` `github`/`withRequirements`/`force`/`version` (newest release in range), `plugins.load` `force`, Install Missing, asking before turning off a needed add-in or updating out of range; Office add-ins' `<Requirements>` sets and methods checked |
| 2026-10-15 | minor | Protocol 2 (2.0.1, shared with GridCraft and DeckCraft): the push channel (standard output read all the time, notifications and anytime requests, 64 MiB lines, flood cut-off), `host.features` `push`/`collab` and `host.collab`, manifest `collab` for transports, `collab.join` in command answers; live sessions in [collab.md](collab.md) |
| 2026-10-15 | minor | Protocol 1.2 (shared with GridCraft and DeckCraft, used by craft-nextcloud): `host.features` and `host.language`; `context.document {path, name, dirty}` for commands and macros; answers with `open` (a local file, opened as File › Open does, with a location `label`) and `dialog` (list, form or message drawn by WordCraft, chaining); manifest `events` and `events/documentOpened`, `documentSaved`, `documentClosed`, sent without holding anything up |
| 2026-10-15 | minor | Ribbon buttons that run the document's macros, saved as its `customUI14.xml`; `macros/run` gets `control {id, tag}`; Developer › Ribbon Buttons and Add to Ribbon in the Macros window |
| 2026-10-14 | minor | Protocol 1.1 (`host/*` requests, one undo step), VBA macros through a macro add-in with the Developer tab's Code group and Macro Security; Office add-ins' task panes on the Word JavaScript API with WordCraft's own Office.js |
| 2026-10-14 | major | Created: out-of-process add-ins (the craft plugin protocol 1 shared with GridCraft: `apps`, `uiFor`, `host.id`), commands, ribbon groups and tabs, right-click menu items, File › Options › Add-ins, the Add-ins dialog, install from GitHub |
