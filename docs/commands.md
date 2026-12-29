# WordCraft command reference

Use the command ID in a [command-line script](mcp.md#scripts-from-the-command-line)
or with the [MCP tools](mcp.md#tools). This example types a line in a blank document
and saves it as a DOCX file.

```sh
wordcraft-cli run --cmd 'text.insert={"text":"First draft"}' --save draft.docx
```

The **Parameters** column describes the arguments. It uses shorthand such as
`number` for a value and `?` for an optional key. Supply actual JSON values in a script.
The **Mutates** column shows whether a command can edit the document according to the registry.
A command marked **no** can still change the selection, change the view or write a file.
Availability depends on the document and selection.

Run `wordcraft-cli commands --json` for the registry in your build, including default
shortcuts and menu locations. To regenerate this file, run `cargo xtask commands`.

[arrange](#arrange) · [canvas](#canvas) · [caret](#caret) · [chart](#chart) · [defaults](#defaults) · [design](#design) · [developer](#developer) · [document](#document) · [draw](#draw) · [edit](#edit) · [equation](#equation) · [fields](#fields) · [file](#file) · [font](#font) · [format](#format) · [hf](#hf) · [insert](#insert) · [layout](#layout) · [link](#link) · [list](#list) · [mailings](#mailings) · [object](#object) · [outline](#outline) · [para](#para) · [picture](#picture) · [proof](#proof) · [readAloud](#readaloud) · [references](#references) · [review](#review) · [select](#select) · [shape](#shape) · [smartArt](#smartart) · [styles](#styles) · [table](#table) · [text](#text) · [tools](#tools) · [view](#view) · [wordArt](#wordart)

## arrange

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `arrange.align` | Align | yes | `{"value": "left\|center\|right"}` |
| `arrange.bounds` | Move or Resize | yes | ``{"width"?: pt, "height"?: pt, "x"?: pt, "y"?: pt, "page"?: n, "to"?: Pos}  (x/y: the top-left on page `page` (0-based, default its page); moving an inline object by x/y floats it. to: an In Line with Text object moves to that text position and stays inline, as a drag does)`` |
| `arrange.bringForward` | Bring Forward | yes | `{}` |
| `arrange.copyTo` | Copy to | yes | ``{"x": pt, "y": pt, "page"?: n} \| {"to": Pos}  (Ctrl+drag: a copy of the selected object lands with its top-left there, or an In Line with Text one at the text position `to`, and is selected; the original and the clipboard stay as they were)`` |
| `arrange.group` | Group | yes | `{}  (groups the selected pictures, shapes and text boxes: the selected one plus those added with select.addObject)` |
| `arrange.moveWithText` | Move with Text | yes | `{"value": bool}  (true: Move with Text, the floating object's vertical position follows its paragraph; false: Fix Position on Page. It stays where it is)` |
| `arrange.nudge` | Nudge | yes | `{"dx"?: pt, "dy"?: pt}` |
| `arrange.position` | Position | yes | `{"preset"?: "topLeft\|topCenter\|topRight\|middleLeft\|middleCenter\|middleRight\|bottomLeft\|bottomCenter\|bottomRight", "x"?: pt, "y"?: pt}` |
| `arrange.rotate` | Rotate | yes | `{"direction": "right\|left\|flipVertical\|flipHorizontal"}  (turns 90° or mirrors the selected picture, shape or text box; its pixels are kept)` |
| `arrange.rotation` | Rotation | yes | `{"degrees": number, "flipH"?: bool, "flipV"?: bool}  (the exact angle, clockwise, of the selected picture, shape or text box; normalised to 0–360)` |
| `arrange.selectionPane` | Selection Pane | no | `{}` |
| `arrange.sendBackward` | Send Backward | yes | `{}` |
| `arrange.ungroup` | Ungroup | yes | `{}` |
| `arrange.wrap` | Wrap Text | yes | `{"wrap": "inline\|square\|tight\|through\|topAndBottom\|behindText\|inFrontOfText"}` |
| `arrange.wrapText` | Wrap Text Sides | yes | `{"side": "bothSides\|left\|right\|largest"}  (the sides of the selected Square, Tight or Through object text flows on; largest: the wider side, line by line)` |

## canvas

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `canvas.expand` | Expand | yes | `{"by"?: pt (default 36)}  (grows the frame right and down; at least enough to show every member)` |
| `canvas.fit` | Fit | yes | `{}  (shrinks the selected canvas's frame to its drawing: the members move to its top-left corner)` |
| `canvas.member` | Canvas Member | yes | ``{"index"?: n, "x"?: pt, "y"?: pt, "width"?: pt, "height"?: pt, "delete"?: bool}  (moves, resizes or removes member `index` of the selected canvas; x/y from the canvas's top-left; without index, returns the members)`` |
| `canvas.scale` | Scale Drawing | yes | `{"factor": number (0.1–10)}  (scales the frame and every member together)` |

## caret

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `caret.docEnd` | Document End | no | `{"extend"?: bool}` |
| `caret.docStart` | Document Start | no | `{"extend"?: bool}` |
| `caret.down` | Down | no | `{"extend"?: bool}` |
| `caret.end` | Line End | no | `{"extend"?: bool}` |
| `caret.home` | Line Start | no | `{"extend"?: bool}` |
| `caret.left` | Left | no | `{"extend"?: bool}` |
| `caret.pageDown` | Page Down | no | `{"extend"?: bool}` |
| `caret.pageUp` | Page Up | no | `{"extend"?: bool}` |
| `caret.paraDown` | Paragraph Down | no | `{"extend"?: bool}` |
| `caret.paraUp` | Paragraph Up | no | `{"extend"?: bool}` |
| `caret.pastCitation` | Move Past Citation | no | `{}` |
| `caret.right` | Right | no | `{"extend"?: bool}` |
| `caret.set` | Set Caret | no | `{"pos": Pos, "extend"?: bool} \| {"page": n, "x": pt, "y": pt}` |
| `caret.up` | Up | no | `{"extend"?: bool}` |
| `caret.wordLeft` | Word Left | no | `{"extend"?: bool}` |
| `caret.wordRight` | Word Right | no | `{"extend"?: bool}` |

## chart

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `chart.dataLabels` | Data Labels | yes | `{"on"?: bool} (no value: switch the data labels on or off)` |
| `chart.editData` | Edit Data | yes | `{"data": {"categories"?: [string], "series"?: [{"name": string, "values": [number\|null]}]}}` |
| `chart.legend` | Legend | yes | `{"pos"?: "right\|left\|top\|bottom\|none"} (no pos: switch the legend on or off)` |
| `chart.title` | Chart Title | yes | `{"text"?: string\|null} (no text: switch the title on or off)` |
| `chart.type` | Change Chart Type | yes | `{"type": "column\|columnStacked\|bar\|barStacked\|line\|area\|pie\|doughnut\|scatter"}` |

## defaults

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `defaults.reset` | Reset Default Formatting | no | `{} — deletes the Normal template: new documents use WordCraft's built-in formatting again. Can't be undone. Open documents don't change.` |

## design

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `design.effects` | Effects | yes | `{}` |
| `design.pageBorders` | Page Borders | yes | ``{"kind"?: "box\|none", "width"?: pt, "color"?: "RRGGBB", "style"?: "single\|double\|dotted\|dashed\|thick\|triple\|dotDash\|wave", "sides"?: {"top"\|"left"\|"bottom"\|"right": {"style"?, "width"?: pt, "color"?: "RRGGBB"} \| null} (exactly these sides, instead of `kind`), "applyTo"?: "section\|document"}`` |
| `design.pageColor` | Page Color | yes | `{"color": "RRGGBB" \| null}` |
| `design.paragraphSpacing` | Paragraph Spacing | yes | `{"value": "default\|none\|compact\|tight\|open\|relaxed\|double"}` |
| `design.scaleFontSizes` | Scale Font Sizes | yes | `{"delta": pt (-1638..1638, not 0) \| "percent": number (-99..1000, not 0; 10 = +10%)} (exactly one)` |
| `design.setDefault` | Set as Default | no | `{"scope"?: "document" (changes nothing) \| "new" (the default)} — the document's style set, document defaults, theme fonts and colours and paragraph spacing, saved in the Normal template for new documents` |
| `design.styleSet` | Style Set | yes | `{"name": "default\|basic\|lines\|shaded\|casual\|centered\|minimalist\|title"}` |
| `design.theme` | Themes | yes | `{"name": string}` |
| `design.themeColors` | Colors | yes | `{"name": string (see design.themes)}` |
| `design.themeFonts` | Fonts | yes | `{"heading": string, "body"?: string}` |
| `design.themes` | Theme List | no | `{}` |
| `design.watermark` | Watermark | yes | `{"text"?: string, "remove"?: bool, "diagonal"?: bool, "color"?: "RRGGBB"}` |

## developer

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `developer.buildingBlock` | Building Block Gallery Content Control | yes | `{"title"?: string, "tag"?: string}` |
| `developer.checkBox` | Check Box Content Control | yes | `{"title"?: string, "tag"?: string, "checked"?: bool}` |
| `developer.chooseItem` | Choose List Item | yes | `{"control"?: tag or title, "at"?: pos, "index"?: number, "value"?: string, "text"?: string}` |
| `developer.comboBox` | Combo Box Content Control | yes | `{"title"?: string, "tag"?: string, "items"?: [string \| {"display": string, "value"?: string}]}` |
| `developer.control` | Content Control at Selection | no | `{"control"?: tag or title, "at"?: pos}` |
| `developer.datePicker` | Date Picker Content Control | yes | `{"title"?: string, "tag"?: string, "format"?: "M/d/yyyy", "date"?: "YYYY-MM-DD"}` |
| `developer.designMode` | Design Mode | no | `{"value"?: bool}` |
| `developer.dropDown` | Drop-Down List Content Control | yes | `{"title"?: string, "tag"?: string, "items"?: [string \| {"display": string, "value"?: string}]}` |
| `developer.picture` | Picture Content Control | yes | `{"title"?: string, "tag"?: string}` |
| `developer.plainText` | Plain Text Content Control | yes | `{"title"?: string, "tag"?: string}` |
| `developer.properties` | Properties | yes | `{"control"?: tag or title, "title"?: string, "tag"?: string, "lockDelete"?: bool, "lockEdit"?: bool, "temporary"?: bool, "multiLine"?: bool, "placeholder"?: string, "items"?: [string \| {"display", "value"}], "format"?: "M/d/yyyy", "checkedSymbol"?: char, "uncheckedSymbol"?: char}` |
| `developer.removeControl` | Remove Content Control | yes | `{"control"?: tag or title, "at"?: pos}` |
| `developer.repeatingSection` | Repeating Section Content Control | yes | `{"title"?: string, "tag"?: string}` |
| `developer.richText` | Rich Text Content Control | yes | `{"title"?: string, "tag"?: string}` |
| `developer.setDate` | Set Date | yes | `{"control"?: tag or title, "at"?: pos, "date": "YYYY-MM-DD"}` |
| `developer.toggleCheckBox` | Toggle Check Box | yes | `{"control"?: tag or title, "at"?: pos, "value"?: bool}` |

## document

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `document.inspect` | Inspect Document | no | `{"text"?: bool}` |
| `document.layout` | Layout Summary | no | `{}` |
| `document.paragraph` | Paragraph Details | no | `{"path": [n], "story"?: Story} → {"paragraph": Paragraph, "resolved": ResolvedPara, "revisionSpans"?: [{"start": byte, "end": byte, "ins"?: revision ID, "del"?: revision ID}]} — offsets are zero-based, half-open UTF-8 byte ranges in stored paragraph.text, including three bytes per inline object placeholder` |
| `document.selection` | Selection | no | `{}` |
| `document.setText` | Replace Document Text | yes | `{"text": string}` |
| `document.text` | Document Text | no | `{}` |

## draw

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `draw.addPen` | Add Pen | no | `{"kind"?: "pen\|pencil\|highlighter", "color"?: "RRGGBB", "width"?: pt}  (adds the pen to the gallery and picks it up)` |
| `draw.convertInk` | Convert to Shapes | yes | `{}` |
| `draw.erase` | Erase Ink | yes | `{"page": n, "x": pt, "y": pt}` |
| `draw.eraser` | Eraser | no | `{"page"?: n, "x"?: pt, "y"?: pt}  (no point: use the eraser; a point: delete the ink stroke there)` |
| `draw.highlighter` | Highlighter | no | `{"color"?: "RRGGBB", "width"?: pt}` |
| `draw.inkToShape` | Ink to Shape | no | `{"value"?: bool}  (no value: convert the lasso-selected strokes, or turn Ink to Shape on or off)` |
| `draw.lasso` | Lasso Select | no | `{"page"?: n, "points"?: [[x, y], …], "clear"?: bool}  (no points: use the lasso; points: select the ink inside that loop; clear: drop the selection)` |
| `draw.lassoColor` | Recolor Selected Ink | yes | `{"color": "RRGGBB"}` |
| `draw.lassoDelete` | Delete Selected Ink | yes | `{}` |
| `draw.lassoMove` | Move Selected Ink | yes | `{"dx": pt, "dy": pt}` |
| `draw.pen` | Pen | no | `{"color"?: "RRGGBB", "width"?: pt}` |
| `draw.pencil` | Pencil | no | `{"color"?: "RRGGBB", "width"?: pt}` |
| `draw.removePen` | Remove Pen | no | `{"index": n}` |
| `draw.replay` | Ink Replay | no | `{"value"?: bool}  (starts or stops Ink Replay; returns the strokes in the order they were drawn)` |
| `draw.select` | Select | no | `{}` |
| `draw.stroke` | Draw Ink | yes | `{"page": n, "points": [[x, y], …] (page points, at most 5000), "tool"?: "pen\|pencil\|highlighter", "color"?: "RRGGBB", "width"?: pt}` |

## edit

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `edit.advancedFind` | Advanced Find | no | `{"text"?: string, …options of edit.find, "in"?: "main\|selection", "highlight"?: bool}` |
| `edit.clearClipboard` | Clear All | no | `{}` |
| `edit.clipboardItems` | Clipboard Items | no | `{}` |
| `edit.clipboardPane` | Clipboard Pane | no | `{"value"?: bool}` |
| `edit.copy` | Copy | no | `{}` |
| `edit.copyFormat` | Copy Formatting | no | `{}` |
| `edit.cut` | Cut | yes | `{}` |
| `edit.deleteClipboardItem` | Delete Clipboard Item | no | `{"index": n (0 = newest)}` |
| `edit.find` | Find | no | `{"text"?: string (omit to open Navigation), "matchCase"?: bool, "wholeWord"?: bool, "matchPrefix"?: bool, "matchSuffix"?: bool, "ignorePunct"?: bool, "ignoreSpace"?: bool, "wildcards"?: bool, "special"?: bool (^p ^t ^# … codes, default true), "regex"?: bool}` |
| `edit.findNext` | Find Next | no | `{"text"?: string, "matchCase"?: bool, "wholeWord"?: bool, "regex"?: bool}` |
| `edit.findPrevious` | Find Previous | no | `{"text"?: string, "matchCase"?: bool, "wholeWord"?: bool, "regex"?: bool}` |
| `edit.findReplace` | Find and Replace | no | `{"tab"?: "find\|replace\|goto" (default replace)}` |
| `edit.formatPainter` | Format Painter | no | `{"sticky"?: bool}` |
| `edit.goBack` | Go Back | no | `{}` |
| `edit.goto` | Go To | no | `{"page"?: n, "pageBy"?: int (pages forward, negative back, from the caret's page), "bookmark"?: string (selects its text), "paragraph"?: n}; none opens Find and Replace on its Go To tab` |
| `edit.insertSpike` | Insert Spike | yes | `{}` |
| `edit.paste` | Paste | yes | `{"text"?: string, "html"?: string, "rtf"?: string, "privateClipboard"?: bool}` |
| `edit.pasteAllClipboard` | Paste All | yes | `{}` |
| `edit.pasteClipboardItem` | Paste Clipboard Item | yes | `{"index": n (0 = newest)}` |
| `edit.pasteFormat` | Paste Formatting | yes | `{}` |
| `edit.pasteMerge` | Paste: Merge Formatting | yes | `{"text"?: string, "html"?: string, "rtf"?: string, "privateClipboard"?: bool}` |
| `edit.pasteNestedTable` | Paste as Nested Table | yes | `{"text"?: string, "html"?: string, "rtf"?: string, "privateClipboard"?: bool} (a copied table with the caret in a table cell nests in that cell; Paste instead inserts its rows or overwrites the cells from the caret's)` |
| `edit.pasteSpecial` | Paste Special | yes | `{"as"?: "formatted"\|"rtf"\|"html"\|"picture"\|"text", "text"?: string, "html"?: string, "rtf"?: string, "picture"?: base64, "privateClipboard"?: bool}` |
| `edit.pasteText` | Paste: Keep Text Only | yes | `{"text"?: string}` |
| `edit.redo` | Redo | no | `{}` |
| `edit.repeat` | Repeat | no | `{}` |
| `edit.replace` | Replace | yes | `{"text": string, "with": string, …options of edit.replaceAll} — Word's Replace button: replaces the match only when it is already selected, then selects the next one. The first call on a caret replaces nothing; call again to replace the selected match, or use edit.replaceAll for every match. Returns {"replaced": 0 \| 1, "remaining": n, "selected": {start, end} \| null}` |
| `edit.replaceAll` | Replace All | yes | ``{"text": string, "with": string (^p ^t ^& ^c …; \\1 with wildcards; with regex also $1 ${n} ${name} $0 $$ \\1 \\n (paragraph mark) \\t), …options of edit.find} (with AutoFormat's smart quotes on, a " or ' typed in `with` goes in curly by the character before it, as typing does, except with regex or special: false (taken as written); ^034 and ^039 stay straight; a match that already reads so, curled the same kind, is left and not counted); replaces in the main text, headers, footers, footnotes, endnotes and text boxes, wherever the caret is. If any one story needs more than 100,000 replacements, nothing is changed.`` |
| `edit.spike` | Spike | yes | `{}` |
| `edit.undo` | Undo | no | `{}` |
| `edit.undoHistory` | Undo History | no | `{}` |
| `edit.undoTo` | Undo Actions | no | `{"count": n (1 = the newest step, like edit.undo; n undoes the newest n steps at once; at most the undo depth)}` |

## equation

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `equation.backspace` | Delete Back in Equation | yes | `{}` |
| `equation.convert` | Convert | yes | `{"to": "professional\|linear", "all"?: bool}` |
| `equation.delete` | Delete in Equation | yes | `{}` |
| `equation.deleteSurrounding` | Delete Around Caret in Equation | yes | `{"before": n, "after": n}` |
| `equation.display` | Change to Display | yes | `{"value"?: bool}` |
| `equation.edit` | Edit Equation | no | `{"pos"?: {"path": [[node, child]…], "off": n}}` |
| `equation.enter` | Enter in Equation | yes | `{}` |
| `equation.exit` | Leave Equation | no | `{"before"?: bool}` |
| `equation.gallery` | Equation Gallery | no | `{}` |
| `equation.get` | Equation Info | no | `{}` |
| `equation.inputFormat` | Input Format | no | `{"format": "unicode\|latex"}` |
| `equation.insertStructure` | Insert Structure | yes | `{"id"?: string (see equation.gallery), "linear"?: string, "latex"?: string}` |
| `equation.insertSymbol` | Insert Symbol | yes | `{"char": string}` |
| `equation.justify` | Justification | yes | `{"jc": "centerGroup\|center\|left\|right"}` |
| `equation.move` | Move in Equation | no | `{"dir": "left\|right\|up\|down\|home\|end\|next\|prev"}` |
| `equation.normalText` | Normal Text | no | `{"value"?: bool}` |
| `equation.number` | Equation Number | yes | `{"value"?: bool}` |
| `equation.set` | Set Equation | yes | `{"linear"?: string, "latex"?: string}` |
| `equation.structure` | Change Structure | yes | `{"action": string (see equation.structureActions), "level"?: n}` |
| `equation.structureActions` | Structure Actions | no | `{}` |
| `equation.type` | Type in Equation | yes | `{"text": string}` |

## fields

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `fields.lock` | Lock Fields | yes | `{}` |
| `fields.next` | Next Field | no | `{}` |
| `fields.previous` | Previous Field | no | `{}` |
| `fields.selected` | Selected Fields | no | `{}` |
| `fields.setCode` | Edit Field Code | yes | `{"code": string}` |
| `fields.toggleCode` | Toggle Field Codes | yes | `{}` |
| `fields.unlink` | Unlink Fields | yes | `{}` |
| `fields.unlock` | Unlock Fields | yes | `{}` |

## file

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `file.accessibility` | Check Accessibility | no | `{}` |
| `file.autosave` | AutoSave | no | `{}` |
| `file.close` | Close | no | ``{"save"?: bool (desktop app's control channel and MCP bridge only: save the shown document, then close it; it does not apply to a background `doc`, which needs force or its own save first), "force"?: bool (desktop app's control channel and MCP bridge only: without save or force a document with unsaved changes is an error and stays open; with force the changes are discarded. Headless sessions never ask; file.closeDocument closes a document there)}`` |
| `file.closeDocument` | Close Document | no | `{"id"?: n (an open document, see view.switchWindows; default the active one), "force"?: bool (discard unsaved changes; without it a document with unsaved changes is an error and stays open)} → {"closed": id, "active": id, "documents": [{"id", "title", "path", "dirty", "active"}]}; closing the last document leaves a new blank one` |
| `file.compatibility` | Check Compatibility | no | `{}` |
| `file.encrypt` | Encrypt with Password | no | ``{"password": string (Word packages and OpenDocument text files (.odt, .ott) are saved encrypted with it; a save in another format is refused, a `copy` is not) \| null or "" (saved unencrypted)}`` |
| `file.exportPdf` | Export PDF | no | `{"path": string, "markup"?: bool (Print Markup: tracked changes marked up and each page scaled down beside the comments in balloons; default file.printMarkup), "strict"?: bool (refuse, writing nothing, if a character can't be drawn or a picture is missing; see file.strictReport)}` |
| `file.exportPng` | Export Page as PNG | no | `{"path": string, "page"?: n (1-based), "scale"?: px per pt, "markup"?: bool (the page with its comments in balloons beside it; default file.printMarkup), "strict"?: bool (refuse, writing nothing, if a character on the page can't be drawn or a picture is missing; see file.strictReport)}` |
| `file.info` | Info | no | `{}` |
| `file.inspect` | Inspect Document | yes | `{"remove"?: ["comments", "revisions", "properties", "hidden", "headers"]} → {found: {comments, revisions, properties, hiddenText, hiddenCount, hidden: [{story: "body\|header\|footer\|footnote\|endnote\|comment\|textBox", part?, text}] (at most 1000), truncated, unsupported: [{story, object: "table\|opaque", ..}] (hidden text not inspected: table styles, verbatim objects), headers}, removed, residual: [..] (hidden text a removal couldn't reach), removedNotes: [{kind, part, text}] (notes whose hidden reference was removed)}; whole hidden paragraphs go with their marks; the removals are refused while the document tracks changes` |
| `file.listTemplates` | Personal Templates | no | `{"dir"?: string (the user templates folder; default: the one saved in File › Options)} → {"dir", "templates": [{"label" (the file name without its extension), "title": string\|null (dc:title), "path", "category" ("" at the top level, else the subfolder's name), "modified": ISO-8601\|null}] (.dotx and .dotm, at most 500, by category then label), "truncated": bool}; a network folder is refused` |
| `file.new` | New | no | `{"template"?: "blank\|sample\|letter\|resume\|report"}` |
| `file.newFromTemplate` | New from Template | no | ``{"path": string, "data"?: base64 (the template's bytes; `path` then only names it), "password"?: string (for a password-protected template), "replaceBlank"?: bool (an untouched blank document gives way to it, as to a file file.open opens)} → a new, untitled document from the template, attached to it`` |
| `file.open` | Open | no | ``{"path": string, "data"?: base64 (the file's bytes; `path` then only names it), "password"?: string (for a password-protected Word or OpenDocument text file)}`` |
| `file.options` | Options | no | ``{"pane"?: "general\|display\|proofing\|save\|language\|accessibility\|advanced\|agents", "author"?: string, "initials"?: string, "defaultZoom"?: integer (10–500 percent)\|"onePage"\|"pageWidth"\|"textWidth"\|"document"\|null (new/opened documents; does not change this view), "overrideDocumentZoom"?: bool (prefer the default over a saved document zoom), "units"?: "inches\|centimeters\|millimeters\|points\|picas\|auto" (auto: the region's), "region"?: string (a locale tag like pl-PL, saved: the paper File › New starts on, the default units and the decimal separator; auto: the system's), "typingReplacesSelection"?: bool, "pasteAdjustsSpacing"?: bool (paste adds the missing space after . ! ? before pasted words; default on), "insertKeyOvertype"?: bool, "skipBlankListParagraphs"?: bool, "overtype"?: bool, "marks"?: {"tabs"?: bool, "spaces"?: bool, "paragraphs"?: bool, "hidden"?: bool}, "checkSpelling"?: bool, "markGrammar"?: bool, "ignoreUppercase"?: bool, "ignoreNumbers"?: bool, "ignoreInternet"?: bool, "dictionariesFolder"?: string (a folder of Hunspell .aff/.dic files searched first, saved; auto: clear the configured folder), "customDictionary"?: string (a custom-word dictionary file like custom.dic, saved; auto: the default custom-dictionary.txt in the settings folder), "userTemplatesFolder"?: string (the folder File › New lists personal templates from, saved; auto: the app's own Templates folder; not a network folder), "defaultFileLocation"?: string (fallback folder for Open and Save As, saved; a remembered folder takes priority; auto: clear the fallback; local folder only), "addWords"?: [string], "removeWords"?: [string]} — with any setting it changes them and opens nothing; without, it opens File › Options (at `pane`). Returns the settings.`` |
| `file.print` | Print | no | `{}` |
| `file.printMarkup` | Print Markup | no | `{"value"?: bool (omit to toggle)} — PDFs, prints and copies show comments (balloons beside each page; a list at the end of HTML, Markdown and text) and tracked changes` |
| `file.printPdf` | Print to PDF | no | `{"path": string, "pagesPerSheet"?: 1 \| 2 \| 4 \| 6 \| 9 \| 16 \| "booklet" \| "bookletReverse", "range"?: "all" \| "current" \| "selection" (the pages the selection touches) \| "custom", "pages"?: "1-3,5" (implies custom), "parity"?: "all" \| "odd" \| "even", "copies"?: 1-999, "collate"?: bool (default true), "paper"?: "none" \| Layout › Size name \| [width,height] in points (scale every page to this paper, centred; the document keeps its size), "compress"?: bool (default true: compress the PDF's content streams; false writes the same pages uncompressed, which is larger)` |
| `file.privacy` | Privacy Settings | no | `{} → {"removePersonalInfo": bool, "removeDateTime": bool} (file.privacyOptions changes them)` |
| `file.privacyOptions` | Privacy Options | yes | `{"removePersonalInfo"?: bool (save comment and revision authors as "Author", no creator or last-modified-by), "removeDateTime"?: bool (save comments and tracked changes without dates)} — at least one; the open document keeps its real names and dates` |
| `file.properties` | Properties | yes | `{"title"?, "subject"?, "author"?, "keywords"?, "comments"?, "category"?, "custom"?: {name: string \| {"value": string, "linkTarget"?: string \| null} \| null (removes)}}; text values and bookmark targets are at most 1 MiB; a string keeps an existing target, an object replaces it (omitted/null target unlinks)` |
| `file.protect` | Protect Document | yes | `{"mode": "none\|readOnly\|comments\|trackedChanges"} (starting enforcement; "none" doesn't stop a protected document — use review.restrict {"stop": true})` |
| `file.recover` | Recover Unsaved Documents | no | `{"restore"?: recoveryId, "discard"?: recoveryId, "reclaimBackups"?: true, "refresh"?: true}; desktop only; returns {enabled,busy,documents,retainedBackupCount,error}; restore loads asynchronously without a file path` |
| `file.rename` | Rename Document | no | `{"name": string (document name; its extension is kept, so the name may be given with or without it)}` |
| `file.save` | Save | no | ``{"path"?: string (required with `copy`), "password"?: string (encrypt this and later saves with it, as file.encrypt does), "markup"?: bool (Print Markup for a PDF, PNG, HTML, Markdown or text copy: comments shown; default file.printMarkup), "format"?: "wordml2003" (an .xml file as a Word 2003 XML Document) \| "flatopc" (as a Word XML Document, the default; saving over a Word 2003 XML file keeps that format), "strict"?: bool (a .pdf or .png only: refuse, writing nothing, if a character can't be drawn or a picture is missing; see file.strictReport), "metricFontNotices"?: bool (for a native PDF save, include the output's [core family, drawn family] pairs in the result), "copy"?: bool (write a copy at `path`, as File › Export does: the document keeps its own file, unsaved changes and save stamps; not with `password`), "flattenRadioControls"?: bool (a Word package copy only: a document with radio groups, which Word and RTF files cannot keep editable, is refused unless this and `copy` are both set; the copy then holds locked labels. An .xml or .rtf file is always refused), "ifUnchanged"?: bool (AutoSave: refuse, writing nothing, if the document's own file was changed or removed by another program since it was opened or saved here)}`` |
| `file.saveAs` | Save As | no | ``{"path": string, "password"?: string, "markup"?: bool, "format"?: string (as file.save), "strict"?: bool (as file.save), "copy"?: bool (as file.save), "flattenRadioControls"?: bool (as file.save: needed with `copy` to save radio groups to a Word package as locked labels)}`` |
| `file.saveTemplate` | Save as Template | no | `{"path": string}` |
| `file.setAuthor` | User Name | no | `{"name": string (author of new tracked changes and comments)}` |
| `file.share` | Share | no | `{}` |
| `file.strictReport` | Strict Export Report | no | `{"markup"?: bool (as file.exportPdf), "page"?: n (1-based: check that page of the page image file.exportPng writes; omit for every page of a PDF)} → {"schema": 1, "strict": "passed" \| "failed", "missing_glyphs": [{"cp": "U+2D30", "count": n}], "missing_pictures": [{"part", "source_part": the story part it is in (word/header2.xml; background, body, header, footer, text box or "" where unknown), "reason": "missing_part" \| "external_target" \| "link_only" \| "undecodable" \| "unsupported_format"}], "truncated": bool (either list was cut at 256 entries), "total_missing_glyphs": n (distinct, past the cap too), "total_missing_pictures": n (past the cap too), "glyphs_truncated": bool, "pictures_truncated": bool}` |
| `file.versions` | Version History | no | `{"save"?: label, "restore"?: index}` |

## font

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `font.add` | Add Font… | no | `{"path"?: string, "data"?: base64, "name"?: string (file name for "data")} — a TTF, OTF, TTC, WOFF or WOFF2 file; none: pick a file` |
| `font.list` | Added Fonts | no | `{"all"?: bool (also every available family)}` |
| `font.loadSystem` | Load System Installed Fonts… | no | `{}` |
| `font.missing` | Missing Fonts | no | `{} → {"missing": [{"font": string, "shownAs": [string] (the families drawn instead), "metricCompatible": bool (its substitute measures like the font), "download"?: {"name": string, "publisher": string, "url": string, "restricted": bool (the publisher limits who may use it: check its licence terms)} (its publisher's download page, when it offers the font at no charge)}]} — the text the current view shows` |
| `font.remove` | Remove Added Font | no | `{"family": string}` |

## format

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `format.allCaps` | All Caps | yes | `{}` |
| `format.bold` | Bold | yes | `{"value"?: bool}` |
| `format.border` | Character Border | yes | `{"value"?: bool}` |
| `format.changeCase` | Change Case | yes | `{"mode"?: "sentence\|lower\|upper\|title\|toggle"}` |
| `format.charStyle` | Apply Character Style | yes | `{"style": string}` |
| `format.clear` | Clear All Formatting | yes | `{}` |
| `format.color` | Font Color | yes | `{"color": "RRGGBB" \| "auto"}` |
| `format.doubleStrikethrough` | Double Strikethrough | yes | `{}` |
| `format.doubleUnderline` | Double Underline | yes | `{}` |
| `format.emboss` | Emboss | yes | `{}` |
| `format.emphasisMark` | Emphasis Mark | yes | `{"mark"?: "none" \| "dot" \| "comma" \| "circle" \| "underDot"}` |
| `format.enclose` | Enclose Characters | yes | `{"shape": "circle\|square\|triangle\|diamond" \| null, "style"?: "shrink\|enlarge", "text"?: string}` |
| `format.engrave` | Engrave | yes | `{}` |
| `format.font` | Font | yes | `{"name"?: string, "eastAsia"?: string}` |
| `format.fontDialog` | Font Dialog | no | `{}` |
| `format.growFont` | Increase Font Size | yes | `{}` |
| `format.growFont1` | Grow Font 1 Point | yes | `{}` |
| `format.hidden` | Hidden | yes | `{}` |
| `format.highlight` | Text Highlight Color | yes | `{"color"?: "yellow\|brightGreen\|turquoise\|pink\|blue\|red\|darkBlue\|teal\|green\|violet\|darkRed\|darkYellow\|gray50\|gray25\|black\|none"} (explicit colour sets it; omitted toggles the last chosen colour, initially yellow)` |
| `format.italic` | Italic | yes | `{"value"?: bool}` |
| `format.outline` | Outline | yes | `{}` |
| `format.phonetic` | Phonetic Guide | yes | `{"ruby"?: string \| null, "align"?: "center\|distributeLetter\|distributeSpace\|left\|right\|rightVertical", "size"?: number, "offset"?: number}` |
| `format.position` | Character Position | yes | `{"points": number}` |
| `format.resetChar` | Reset Character Formatting | yes | `{}` |
| `format.scale` | Character Scale | yes | `{"percent": number}` |
| `format.set` | Set Character Formatting | yes | `{"props": CharProps}` |
| `format.setDefault` | Set As Default (Font) | yes | `{"props": CharProps (as format.set; text language is left out), "scope"?: "document" (this document only) \| "new" (this document and all new documents based on the Normal template; the default)} — the document's default character formatting and the Normal style's` |
| `format.shading` | Character Shading | yes | `{"color": "RRGGBB" \| null}` |
| `format.shadow` | Shadow | yes | `{}` |
| `format.shrinkFont` | Decrease Font Size | yes | `{}` |
| `format.shrinkFont1` | Shrink Font 1 Point | yes | `{}` |
| `format.size` | Font Size | yes | `{"size": number}` |
| `format.smallCaps` | Small Caps | yes | `{}` |
| `format.spacing` | Character Spacing | yes | `{"points": number}` |
| `format.state` | Formatting at Selection | no | `{}` |
| `format.strikethrough` | Strikethrough | yes | `{"value"?: bool}` |
| `format.subscript` | Subscript | yes | `{}` |
| `format.superscript` | Superscript | yes | `{}` |
| `format.textEffects` | Text Effects | yes | `{"style"?: "solid"\|"outlined"\|"hollow"\|"gradient"\|"shadowed"\|"glowing"\|"reflected"\|"sunset", "clear"?: bool, "fill"?: "RRGGBB"\|"none" (hollow)\|{"color": "RRGGBB", "transparency"?: %}\|{"gradient": ["RRGGBB", …], "angle"?: deg}\|null (the run's colour), "outline"?: "RRGGBB"\|"none"\|{"color"?: "RRGGBB"\|null, "width"?: pt, "transparency"?: %}\|null, "shadow"?: preset\|{"color"?, "transparency"?, "blur"?, "distance"?, "angle"?}\|null, "glow"?: pt\|{"color"?, "size"?, "transparency"?}\|null, "reflection"?: bool\|"none"\|{"transparency"?: %, "size"?: %, "distance"?: pt}\|null}  (an omitted key is left as it is; with a shape selected or the caret in a text box, the box's whole text)` |
| `format.underline` | Underline | yes | `{"value"?: bool, "style"?: "single\|double\|thick\|dotted\|dash\|dotDash\|dotDotDash\|wave\|words"}` |
| `format.underlineColor` | Underline Color | yes | `{"color": "RRGGBB" \| "auto"} (the underline's own colour; "auto" follows the text colour)` |
| `format.wordUnderline` | Underline Words Only | yes | `{}` |

## hf

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `hf.next` | Next Section | no | `{}` |
| `hf.position` | Header/Footer Position | yes | `{"header"?: pt, "footer"?: pt}` |
| `hf.previous` | Previous Section | no | `{}` |

## insert

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `insert.autoText` | AutoText | yes | `{"save"?: name, "in"?: "document", "insert"?: name, "delete"?: name} → {"parts": names, "document": the document's AutoText}` |
| `insert.blankPage` | Blank Page | yes | `{}` |
| `insert.bookmark` | Bookmark | yes | `{"name": string}` |
| `insert.canvas` | Drawing Canvas | yes | `{"width"?: pt (default 432 = 6"), "height"?: pt (default 216 = 3"), "fill"?: "RRGGBB", "outline"?: "RRGGBB"}  (in line with text at the caret; it stays selected, so the next Pictures, Shapes or Text Box goes inside it)` |
| `insert.chart` | Chart | yes | `{"type"?: "column\|columnStacked\|bar\|barStacked\|line\|area\|pie\|doughnut\|scatter", "data"?: {"categories": [string], "series": [{"name": string, "values": [number\|null]}]}, "title"?: string, "legend"?: "right\|left\|top\|bottom\|none", "dataLabels"?: bool, "width"?: pt, "height"?: pt} (no params: the chart type picker)` |
| `insert.closeHeader` | Close Header and Footer | no | `{}` |
| `insert.coverPage` | Cover Page | yes | `{"title"?: string, "subtitle"?: string, "author"?: string}` |
| `insert.createFooter` | Footer | yes | `{"page"?: number (0-based; default: the caret's section)} — the footer that page shows, created if it has none, with the caret in it` |
| `insert.createHeader` | Header | yes | `{"page"?: number (0-based; default: the caret's section)} — the header that page shows, created if it has none, with the caret in it` |
| `insert.crossReference` | Cross-reference | yes | `{"to": "heading\|bookmark\|figure\|table\|equation\|label:<Name> (a caption label of your own)", "target": string (text / name / number), "show"?: "text\|page\|number\|aboveBelow"} or {} to list targets` |
| `insert.dateField` | Insert Date Field | yes | `{}` |
| `insert.dateTime` | Date & Time | yes | `{"format"?: "M/d/yyyy", "update"?: bool, "language"?: "en-US\|pt-BR"}` |
| `insert.deleteBookmark` | Delete Bookmark | yes | `{"name": string}` |
| `insert.docProperty` | Document Property | yes | `{"name": "Title\|Author\|Subject\|Keywords\|Comments\|Category"}` |
| `insert.dropCap` | Drop Cap | yes | `{"position"?: "none"\|"dropped"\|"margin" (default dropped), "lines"?: 1..10 (default 3; 0 = none), "distance"?: pt from the text (0..1584, default 0), "font"?: family (omit for the text's font), "keep"?: bool (true: each selected paragraph that has a drop cap keeps its own lines, distance and font unless given here)}` |
| `insert.editFooter` | Edit Footer | no | `{"page"?: number (0-based: the footer that page shows, created if it has none)}` |
| `insert.editHeader` | Edit Header | no | `{"page"?: number (0-based: the header that page shows, created if it has none)}` |
| `insert.equation` | Equation | yes | `{"linear"?: string, "latex"?: string, "builtin"?: "pythagoras\|area\|quadratic\|binomial\|expansion\|euler\|derivative\|taylor\|gaussian\|fourier\|trig1\|trig2\|normal\|bayes", "display"?: bool, "edit"?: bool (default true)}` |
| `insert.field` | Field | yes | `{"instr": string, "result"?: string}` |
| `insert.footer` | Footer | yes | `{"text"?: string, "preset"?: "blank\|blankThree\|pageNumber"}` |
| `insert.header` | Header | yes | `{"text"?: string, "preset"?: "blank\|blankThree\|title"}` |
| `insert.horizontalLine` | Horizontal Line | yes | `{}` |
| `insert.icon` | Icons | yes | `{"id"?: string (omit to list the library), "color"?: "RRGGBB", "size"?: pt, "query"?: string, "category"?: string}` |
| `insert.link` | Link | yes | `{"url": string} \| {"bookmark": name} \| {"heading": block (see link.targets)} \| {"top": true}, "text"?: string (Place in This Document: a bookmark, a heading or the top of the document); for every target, the result has a "warning" when a selection keeps its own text instead of "text"` |
| `insert.object` | Object | yes | `{"path": string}` |
| `insert.pageBreak` | Page Break | yes | `{}` |
| `insert.pageField` | Insert Page Field | yes | `{}` |
| `insert.pageNumber` | Page Number | yes | `{"position"?: "top\|bottom\|current", "align"?: "left\|center\|right", "format"?: "x of y"}` |
| `insert.picture` | Pictures | yes | `{"path"?: string, "data"?: base64, "width"?: pt, "alt"?: string}` |
| `insert.quickParts` | Quick Parts | yes | `{"save"?: name (from the selection), "in"?: "document" (save into the document's own building blocks, kept in its file; else this session's), "insert"?: name, "delete"?: name} → {"parts": names (this session's, then the document's Quick Parts), "document": the document's Quick Parts}` |
| `insert.removeEmptyHeaders` | Close Header and Footer | yes | `{}` |
| `insert.removeFooter` | Remove Footer | yes | `{}` |
| `insert.removeHeader` | Remove Header | yes | `{}` |
| `insert.removeLink` | Remove Hyperlink | yes | `{}` |
| `insert.shape` | Shapes | yes | `{"kind": "rectangle\|roundedRectangle\|ellipse\|triangle\|diamond\|line\|arrow\|star\|heart\|straightConnector\|elbowConnector\|curvedConnector", "width"?: pt, "height"?: pt, "fill"?: "RRGGBB", "stroke"?: "RRGGBB", "arrow"?: "none"\|"start"\|"end"\|"both" (lines and connectors; glue a connector's ends with shape.connect)}` |
| `insert.signatureLine` | Signature Line | yes | `{"signer"?: string, "title"?: string}` |
| `insert.smartArt` | Diagram | yes | `{"layout"?: "basicList\|process\|cycle\|hierarchy\|pyramid\|radial\|matrix\|venn", "items"?: [string \| {"text": string, "level"?: 0-7, "color"?: RRGGBB}], "colors"?: "accent1…accent6\|colorful", "width"?: pt, "height"?: pt} (no items: sample items for the layout)` |
| `insert.spreadsheet` | Spreadsheet Table | yes | `{"csv"?: string, "values"?: [[cell, …], …] (rows of equal length, at most 1000 rows × 63 columns; wins over csv), "header"?: bool (first row repeats on each page), "style"?: table style name (GridTable1Light if present, otherwise the standard insert-table style)}` |
| `insert.symbol` | Symbol | yes | `{"char": string, "font"?: family (the symbol's own font)}` |
| `insert.table` | Table | yes | `{"rows": n, "cols": n, "style"?: string}` |
| `insert.textBox` | Text Box | yes | `{"text"?: string, "width"?: pt, "height"?: pt}` |
| `insert.textFromFile` | Text from File | yes | `{"path": string}` |
| `insert.timeField` | Insert Time Field | yes | `{}` |
| `insert.wordArt` | Decorative Text | yes | `{"text"?: string, "style"?: Decorative Text style id (see format.textEffects), "transform"?: "textArchUp"\|"textArchDown"\|"textCircle"\|"textWave1"\|… (a DrawingML preset text warp)}` |

## layout

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `layout.break` | Breaks | yes | `{"kind": "page\|column\|textWrapping\|nextPage\|continuous\|evenPage\|oddPage"}` |
| `layout.columns` | Columns | yes | `{"count": 1-12, "space"?: pt, "separator"?: bool, "preset"?: "left\|right", "widths"?: [[width pt, space after pt], …] (unequal columns; sets the count), "apply"?: "section\|document\|forward\|selection"} (default: selection when text is selected in the main text — section breaks around it — else section)` |
| `layout.differentFirstPage` | Different First Page | yes | `{}` |
| `layout.differentOddEven` | Different Odd & Even Pages | yes | `{}` |
| `layout.documentGrid` | Document Grid | yes | `{"type"?: "none\|lines\|linesAndChars\|snapToChars", "linesPerPage"?: n (sets the line pitch from the text height), "charsPerLine"?: n (sets the character pitch from the text width), "linePitch"?: pt, "charSpace"?: n (4096ths of a point added to the default font size: the character pitch)} — left out stays as it is; returns the grid with its lines per page and characters per line` |
| `layout.fitOnePage` | Fit One Page | yes | `{"maxDeltaPt"?: pt (default: 2.0), "stepPt"?: pt (default: the built-in discrete candidate table; when given, up to 20 fine steps), "adjustSpacing"?: bool (default: true)}` |
| `layout.hyphenation` | Hyphenation | yes | `{"value"?: bool (automatic; toggles when nothing is given), "zone"?: pt, "caps"?: bool (hyphenate words in capitals), "limit"?: n (consecutive hyphens, 0 = no limit)}` |
| `layout.lineNumbers` | Line Numbers | yes | `{"value"?: "none\|continuous\|restartPage\|restartSection", "start"?: 1-32767, "countBy"?: 1-100, "distance"?: pt (0 = auto)}` |
| `layout.linkToPrevious` | Link to Previous | yes | `{"footer"?: bool} (refused in the first section, which has none before it)` |
| `layout.manualHyphenation` | Manual Hyphenation | no | `{"from"?: Pos (default: the caret)} → the next word at a line end that could be hyphenated: {"word", "pos", "points": [char index], "suggest": char index} or {"done": true}` |
| `layout.margins` | Margins | yes | `{"preset"?: "normal\|narrow\|moderate\|wide\|mirrored\|office2003", "top"?: pt, "bottom"?: pt, "left"?: pt, "right"?: pt, "gutter"?: pt, "mirror"?: bool}` |
| `layout.orientation` | Orientation | yes | `{"value": "portrait\|landscape"}` |
| `layout.pageNumberFormat` | Format Page Numbers | yes | `{"format"?: "decimal\|lowerRoman\|upperRoman\|lowerLetter\|upperLetter", "start"?: n \| null} ("start" left out: the numbering keeps its start; null: the pages number on from the section before; a number: numbering starts there)` |
| `layout.pageSetup` | Page Setup | yes | `{"section"?: SectionProps} (replaces the whole section, headers and footers included; checked like Size, Margins, Columns, Line Numbers, Footnotes and Page Borders: non-finite numbers and margins that leave no room for text are refused; negative marginTop/marginBottom are kept as exact margins and counted by their magnitude while negative marginLeft/marginRight clamp to 0; page sides 7.2–1584 pt, 1–12 columns with 0–300 pt gaps, header/footer/gutter 0–1584 pt, page border width 0.25–6 pt and distance 0–31 pt, note start 1–32767, line numbers start 1–32767, countBy 1–100, distance 0–1584 pt are clamped)` |
| `layout.section` | Section Properties | no | `{}` |
| `layout.sectionRtl` | Right-to-Left Section | yes | `{"value"?: bool} (true: the section's columns run right to left; without a value it toggles)` |
| `layout.setDefault` | Set As Default (Page Setup) | no | `{"scope"?: "document" (this document only) \| "new" (this document and all new documents based on the Normal template; the default)} — the caret's section's paper, orientation, margins, header and footer distance, vertical alignment and different first page, and the document's different odd and even pages and mirrored margins, for new documents ("document" changes nothing: Page Setup's OK already did)` |
| `layout.size` | Size | yes | `{"name"?: "Letter\|Legal\|A4\|…", "width"?: pt, "height"?: pt} (each side clamped to 7.2–1584 pt, 0.1–22 in; the section keeps its orientation)` |
| `layout.textDirection` | Text Direction | yes | `{"value"?: "horizontal\|down\|up"} (also lrTb\|tbRl\|btLr; down: rotate all text 90°, lines top to bottom stacking right to left; up: 270°; default: the next after the current). In a table cell it turns the selected cells, in a text box the box; anywhere else the section(s) of the selection` |
| `layout.verticalAlign` | Vertical Alignment | yes | `{"value": "top\|center\|justify\|bottom"} (also both\|justified; anything else is top). Justified shares each page's spare room between its paragraphs and tables` |

## link

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `link.targets` | Link | no | `{}` |

## list

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `list.define` | Define New Multilevel List | yes | `{"levels": [{"format"?: "decimal\|lowerLetter\|upperLetter\|lowerRoman\|upperRoman\|decimalZero\|ordinal\|bullet\|none", "text"?: "%1.%2." (%n = level n's number; the bullet character for bullet), "start"?: n, "restartAfter"?: 0-8 (0 = never; omit = the level above), "style"?: paragraph style linked to the level \| null, "align"?: "left\|center\|right", "alignedAt"?: pt, "indentAt"?: pt, "follow"?: "tab\|space\|nothing", "tabAt"?: pt \| null, "font"?: string \| null, "bold"?: bool, "italic"?: bool, "color"?: "RRGGBB" \| null, "legal"?: bool}, …] (index = level, up to 9; fields left out keep the base list's), "num"?: non-negative 32-bit JSON integer list id to change in place (default: a new list), "apply"?: bool (default true: number the selected paragraphs), "name"?: string}` |
| `list.get` | List Definition | no | `{"num"?: non-negative 32-bit JSON integer list id (default: the caret's list)} → {"num", "levels": [as list.define]}` |
| `list.multilevelPreset` | Multilevel List Library | yes | `{"preset": "headings" (1 / 1.1 / 1.1.1) \| "paddedHeadings" (1 / 1.01 / 1.01.01) \| "statute" (1 / 1(a) / 1(a)(1) / 1(a)(1)A / 1(a)(1)A(i)) \| "article" (Article I. / Section 1.01 / (a)) \| "outlineHeadings" (I. / A. / 1.) \| "chapter" (Chapter 1, lower levels unnumbered)} — a new list whose nine levels are linked to Heading 1–9: every paragraph in those styles is numbered, selected paragraphs already in a Heading style keep it, and any other selected paragraph becomes Heading 1 (the first level)` |

## mailings

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `mailings.addressBlock` | Address Block | yes | `{}` |
| `mailings.checkErrors` | Check for Errors | no | `{}` |
| `mailings.editRecipients` | Edit Recipient List | no | `{"rows"?: [{field: value}] \| [[value]], "fields"?: [string]} (no params: the list as {headers, rows (every record), records (how many merge), rules, sort})` |
| `mailings.envelopes` | Envelopes | yes | `{"delivery": string, "return"?: string, "size"?: "Envelope #10\|#9\|Monarch\|DL\|C4\|C5\|C6\|B5", "width"?: pt, "height"?: pt, "add"?: bool (add to this document instead of a new one)}` |
| `mailings.filterRecipients` | Filter Recipients | no | ``{"rules"?: [{"field": string, "op": "equal\|notEqual\|less\|greater\|lessOrEqual\|greaterOrEqual\|blank\|notBlank\|contains\|notContains", "value"?: string, "join"?: "and\|or" (with the rule before; And binds tighter)}], "sort"?: [{"field": string, "descending"?: bool}]} (replaces the filter; `sort` too when given; `sort` also accepts a field name, one key object or null; array entries may also be field names; {} clears both). Preview, Finish & Merge and labels use only the matching records, in sort order`` |
| `mailings.findRecipient` | Find Recipient | yes | `{"text": string}` |
| `mailings.finish` | Finish & Merge | yes | `{"path"?: string (save the merged document; a protected document's merge is encrypted with its password, and a format that can't keep it is refused), "records"?: "all\|current" (current: the previewed record; default all, or from/to), "from"?: n, "to"?: n (record numbers, 1 = the first)}` |
| `mailings.first` | First Record | yes | `{}` |
| `mailings.goToRecord` | Go to Record | yes | `{"record": n (1 = the first; past either end goes to the first or last record)}` |
| `mailings.greetingLine` | Greeting Line | yes | `{}` |
| `mailings.highlightFields` | Highlight Merge Fields | no | `{}` |
| `mailings.insertField` | Insert Merge Field | yes | `{"field": string}` |
| `mailings.labels` | Labels | yes | `{"text"?: string, "product"?: "letter-3x10\|letter-2x10\|letter-2x7\|letter-2x5\|letter-4x20\|a4-3x7\|a4-2x7\|a4-3x8\|a4-2x4", "rows"?: n, "cols"?: n, "fromRecipients"?: bool (one label per selected recipient, continuing across sheets), "single"?: {"row": n, "col": n}}` |
| `mailings.last` | Last Record | yes | `{}` |
| `mailings.matchFields` | Match Fields | no | `{}` |
| `mailings.next` | Next Record | yes | `{}` |
| `mailings.preview` | Preview Results | yes | `{}` |
| `mailings.previous` | Previous Record | yes | `{}` |
| `mailings.printDocuments` | Print Documents | yes | `{"records"?: "all\|current", "from"?: n, "to"?: n} (merges into a new document, as Finish & Merge does, and opens Print for it)` |
| `mailings.recipients` | Select Recipients | no | `{"csv"?: string, "path"?: string (.csv/.tsv/.txt, or a .xlsx/.xlsm/.xls/.ods workbook), "data"?: base64 (a file's bytes, as for path), "encoding"?: string (a text list's encoding, e.g. "gbk", "big5", "shift_jis", "utf-16le"; default: detected), "sheet"?: name \| number (1 = first; a workbook with several sheets and no sheet answers {"sheets": [...], "chooseSheet": true} and loads nothing), "headers"?: bool (default true: the first non-blank row names the fields; false: fields are Column 1…N), "rows"?: [{field: value}] \| [[value]], "fields"?: [string] (column order; required with array rows)}` |
| `mailings.rules` | Rules | yes | `{"rule": "IF\|SKIPIF\|NEXTIF\|NEXT\|MERGEREC", "field"?, "value"?, "then"?, "else"?}` |
| `mailings.sortRecipients` | Sort Recipients | no | ``{"sort"?: [{"field": string, "descending"?: bool}]} \| {"field": string, "descending"?: bool} (`sort` also accepts a field name, one key object or null; array entries may also be field names; no params: the list's own order)`` |
| `mailings.start` | Start Mail Merge | no | `{"kind": "letters\|emails\|envelopes\|labels\|directory\|normal"}` |

## object

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `object.altText` | Alt Text | yes | `{"text"?: string, "title"?: string, "decorative"?: bool} (the selected picture, shape, text box, group or chart)` |
| `object.saveEmbedded` | Save Embedded File As | no | ``{"path"?: string} → {saved, path?, name (the file's own name, as `oleObject1.xlsx`), part?, bytes?}  (the file the selected embedded object holds, as it is stored in the document; without a path the app asks where to save it; refused for a linked object, an object kept in OLE storage, an object in an OpenDocument file, or a picture that holds no file, and for a path that is an open document's file by any name)`` |

## outline

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `outline.close` | Close Outline View | no | `{}` |
| `outline.collapse` | Collapse | no | `{"block"?: body paragraph index (default: the selection)}` |
| `outline.demote` | Demote | yes | `{}` |
| `outline.demoteToBody` | Demote to Body Text | yes | `{}` |
| `outline.expand` | Expand | no | `{"block"?: body paragraph index (default: the selection)}` |
| `outline.firstLineOnly` | Show First Line Only | no | `{"value"?: bool}` |
| `outline.level` | Outline Level | yes | `{"level": 1-9 \| "body"}` |
| `outline.moveDown` | Move Down | yes | `{}` |
| `outline.moveUp` | Move Up | yes | `{}` |
| `outline.promote` | Promote | yes | `{}` |
| `outline.promoteToHeading1` | Promote to Heading 1 | yes | `{}` |
| `outline.selectSubtree` | Select Heading and Content | no | `{"block"?: body paragraph index (default: the selection)}` |
| `outline.showAll` | Show All Levels | no | `{}` |
| `outline.showFormatting` | Show Text Formatting | no | `{"value"?: bool}` |
| `outline.showLevel` | Show Level | no | `{"level": 1-9 \| "all"}` |
| `outline.showLevel1` | Show Level 1 | no | `{}` |
| `outline.showLevel2` | Show Level 2 | no | `{}` |
| `outline.showLevel3` | Show Level 3 | no | `{}` |
| `outline.showLevel4` | Show Level 4 | no | `{}` |
| `outline.showLevel5` | Show Level 5 | no | `{}` |
| `outline.showLevel6` | Show Level 6 | no | `{}` |
| `outline.showLevel7` | Show Level 7 | no | `{}` |
| `outline.showLevel8` | Show Level 8 | no | `{}` |
| `outline.showLevel9` | Show Level 9 | no | `{}` |
| `outline.state` | Outline State | no | `{}` |
| `outline.toggle` | Expand or Collapse Heading | no | `{"block"?: body paragraph index (default: the selection)}` |

## para

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `para.addSpaceBefore` | Add Space Before Paragraph | yes | `{}` |
| `para.align` | Alignment | yes | `{"value": "left\|center\|right\|justify\|distribute (as seen on the page) \| start\|end (reading direction)"}` |
| `para.alignCenter` | Center | yes | `{}` |
| `para.alignLeft` | Align Left | yes | `{}` |
| `para.alignRight` | Align Right | yes | `{}` |
| `para.asianTypography` | Asian Typography | yes | `{"kinsoku"?: bool (East Asian line-breaking rules), "wordWrap"?: bool (false: Latin words may break at any character), "overflowPunct"?: bool (hanging punctuation), "topLinePunct"?: bool (compress punctuation at the start of a line), "autoSpaceDE"?: bool (space between Asian and Latin text), "autoSpaceDN"?: bool (space between Asian text and numbers)} — flags left out stay as they are; returns the flags at the caret` |
| `para.blankBetween` | Insert Blank Paragraphs Between | yes | `{"scope"?: "selection\|all", "after"?: bool (also after the last paragraph)}` |
| `para.borders` | Borders | yes | ``{"kind": "bottom\|top\|left\|right\|none\|all\|outside\|inside\|horizontalLine", "width"?: pt, "color"?: "RRGGBB", "style"?: "single\|double\|dotted\|dashed\|thick\|triple\|dotDash\|wave", "sides"?: Sides} where Sides = {"top"\|"left"\|"bottom"\|"right"\|"between": {"style"?, "width"?: pt, "color"?: "RRGGBB"} \| null}: exactly these sides (others off), instead of `kind` (with whole table cells selected, `kind` borders the cells as a block instead of their paragraphs)`` |
| `para.bullets` | Bullets | yes | `{"kind"?: "bullet" \| single char, "off"?: bool}` |
| `para.convertBreaks` | Convert Line Breaks to Paragraphs | yes | `{"scope"?: "selection\|all"}` |
| `para.defineBullet` | Define New Bullet | yes | `{"char"?: one character (default ★), "font"?: family (the bullet's own font; "" = the text's), "size"?: pt, "bold"?: bool, "italic"?: bool, "color"?: "RRGGBB" \| "auto", "align"?: "left\|center\|right"} (the selected paragraphs get a list of their own; each keeps its level)` |
| `para.defineNumber` | Define New Number Format | yes | `{"format": "decimal\|upperRoman\|lowerLetter…", "text"?: "%1.", "start"?: n}` |
| `para.demote` | Demote | yes | `{}` |
| `para.dialog` | Paragraph Settings | no | `{}` |
| `para.distribute` | Distributed | yes | `{}` |
| `para.double` | Double Spacing | yes | `{}` |
| `para.hangingIndent` | Hanging Indent | yes | `{}` |
| `para.heading1` | Heading 1 | yes | `{}` |
| `para.heading2` | Heading 2 | yes | `{}` |
| `para.heading3` | Heading 3 | yes | `{}` |
| `para.indent` | Increase Indent | yes | `{}` |
| `para.indentToSpaces` | Convert Indents to Spaces | yes | `{"scope"?: "selection\|all"}` |
| `para.indents` | Indents | yes | `{"left"?: pt, "right"?: pt, "firstLine"?: pt (negative = hanging)}` |
| `para.justify` | Justify | yes | `{}` |
| `para.keepLines` | Keep Lines Together | yes | `{"value"?: bool}` |
| `para.keepNext` | Keep with Next | yes | `{"value"?: bool}` |
| `para.lineSpacing` | Line and Paragraph Spacing | yes | `{"value": number (multiple) } \| {"atLeast": pt} \| {"exactly": pt}` |
| `para.listLevel` | Change List Level | yes | `{"level": 0-8}` |
| `para.ltr` | Left-to-Right Text Direction | yes | `{"value"?: bool (false = right to left)}` |
| `para.moveDown` | Move Paragraph Down | yes | `{}` |
| `para.moveUp` | Move Paragraph Up | yes | `{}` |
| `para.multilevel` | Multilevel List | yes | `{"kind"?: "legal\|outline"}` |
| `para.normal` | Normal Style | yes | `{}` |
| `para.numbering` | Numbering | yes | `{"kind"?: "numbered\|numberedParen\|outline\|upperLetter\|lowerLetter\|lowerLetterDot\|lowerRoman", "off"?: bool}` |
| `para.oneAndHalf` | 1.5 Line Spacing | yes | `{}` |
| `para.outdent` | Decrease Indent | yes | `{}` |
| `para.outlineLevel` | Outline Level | yes | `{}` |
| `para.pageBreakBefore` | Page Break Before | yes | `{"value"?: bool}` |
| `para.promote` | Promote | yes | `{}` |
| `para.removeBlank` | Delete Blank Paragraphs | yes | `{"scope"?: "selection\|all"}` |
| `para.removeExtraSpaces` | Remove Extra Spaces | yes | `{"scope"?: "selection\|all"}` |
| `para.removeHanging` | Reduce Hanging Indent | yes | `{}` |
| `para.removeLineBreaks` | Remove Line Breaks | yes | `{"scope"?: "selection\|all"}` |
| `para.removeSpaceAfter` | Remove Space After Paragraph | yes | `{}` |
| `para.reset` | Reset Paragraph Formatting | yes | `{}` |
| `para.restartNumbering` | Restart at 1 | yes | `{}` |
| `para.rtl` | Right-to-Left Text Direction | yes | `{"value"?: bool (false = left to right)}` |
| `para.separateParagraphs` | Separate Paragraphs | yes | `{"scope"?: "selection\|all"}` |
| `para.set` | Set Paragraph Formatting | yes | ``{"props": ParaProps, "onPage"?: {"align"?: "left\|center\|right\|justify\|distribute", "left"?: pt, "right"?: pt} (alignment and indents as seen on the page: each paragraph's own direction, after `props`, says which edge is its start)}`` |
| `para.setDefault` | Set As Default (Paragraph) | yes | `{"props": ParaProps (as para.set), "scope"?: "document" (this document only) \| "new" (this document and all new documents based on the Normal template; the default)} — the document's default paragraph formatting and the Normal style's` |
| `para.setNumberingValue` | Set Numbering Value | yes | `{"value": n}` |
| `para.shading` | Shading | yes | ``{"color": "RRGGBB" \| null, "paragraph"?: bool} (text selected inside one paragraph is shaded itself, as in Word; otherwise in a table the selected cells are shaded; `paragraph: true` shades the paragraphs instead, as Borders and Shading › Apply to: Paragraph)`` |
| `para.single` | Single Spacing | yes | `{}` |
| `para.sort` | Sort | yes | `{"descending"?: bool}` |
| `para.spacesToIndent` | Convert Spaces to Indentation | yes | `{"scope"?: "selection\|all"}` |
| `para.spacing` | Paragraph Spacing | yes | `{"before"?: pt, "after"?: pt, "beforeAuto"?: bool, "afterAuto"?: bool (automatic, HTML-style spacing: 14 pt)}` |
| `para.style` | Apply Style | yes | `{"style": string (name or id)}` |
| `para.tabs` | Tabs | yes | `{"tabs"?: [TabStop] (replace the direct stops), "set"?: [TabStop], "clear"?: [pt], "clearAll"?: bool, "default"?: pt} where TabStop = {"pos": pt, "align"?: "left\|center\|right\|decimal\|bar", "leader"?: "none\|dot\|hyphen\|underscore\|middleDot"}` |
| `para.trimLeadingSpaces` | Remove Leading Spaces | yes | `{"scope"?: "selection\|all"}` |
| `para.widowControl` | Widow/Orphan Control | yes | `{"value"?: bool}` |

## picture

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `picture.altText` | Alt Text | yes | `{"text": string, "title"?: string, "decorative"?: bool}` |
| `picture.border` | Picture Border | yes | `{"color"?: "RRGGBB", "width"?: px} (replaces the picture's border)` |
| `picture.change` | Change Picture | yes | `{"path"?: string, "data"?: base64}` |
| `picture.color` | Color | yes | `{"mode": "grayscale\|sepia\|washout\|blackAndWhite\|saturation\|tint", "saturation"?: 0..400}` |
| `picture.compress` | Compress Pictures | yes | `{"maxPixels"?: n}` |
| `picture.corrections` | Corrections | yes | `{"brightness"?: -100..100, "contrast"?: -100..100, "sharpen"?: -100..100}` |
| `picture.crop` | Crop | yes | `{"left"?, "top"?, "right"?, "bottom"? (fractions of the source 0–0.95; the two sides of an axis keep at least 5% between them; a side left out is uncropped), "width"?: pt, "height"?: pt (the new display size, in the same undo step; a floating picture also moves by what a left/top crop trims, so the visible part stays put)}` |
| `picture.effects` | Artistic Effects | yes | `{"effect": "blur\|sharpen\|invert\|posterize\|pixelate\|none"} (replaces the picture's effect)` |
| `picture.iconColor` | Icon Color | yes | `{"color": "RRGGBB"}` |
| `picture.removeBackground` | Remove Background | yes | `{"tolerance"?: 0..255}` |
| `picture.reset` | Reset Picture | yes | `{}` |
| `picture.size` | Size | yes | `{"width"?: pt, "height"?: pt, "lockAspect"?: bool, "scale"?: percent, "original"?: bool} (scale: of the current size, or with original of the picture's original size, its pixels at 96 ppi less what is cropped; original alone restores that size; one side alone keeps the proportions unless lockAspect is false; 1–4000 pt: when the proportions are kept (from the original, or with both sides having a length), a side past 4000 pt shrinks the other with it; a side the call leaves as it was keeps its size, a straight line's 0 too)` |
| `picture.style` | Picture Styles | yes | `{"style": "simpleFrame\|thickFrame\|rounded\|softEdge\|shadow"} (replaces the picture's style and border)` |
| `picture.transparency` | Transparency | yes | `{"percent": 0..100}` |

## proof

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `proof.installPack` | Install Language Pack | no | `{"locale": string (a pack's locale from proof.packs, like nl or pt-pt)} — downloads, verifies (sha256) and installs it; spelling and hyphenation in that language use it at once. Needs downloading on (only the person in the app can turn it on). Opens nothing. In the app it runs in the background and returns {"started": true}: follow it with proof.packs ("installing", then "installed" or "errors"); elsewhere it returns when installed.` |
| `proof.packs` | Language Packs | no | `{"refresh"?: bool (fetch the pinned index again; only while downloading is on; in the app it runs in the background: see "refreshing")} — opens nothing. Returns {"packs": [{"locale", "name", "size" (bytes), "licence" (SPDX), "class", "source" (where the data comes from), "archive" (the download), "spelling", "hyphenation", "installed"}], "languages": [{"tags", "pack", "installed", "size", "proofing" (built_in, installed, own_dictionary, system_dictionary, install, grammar_built_in, not_available), "default"}] (Options › Language › Your languages), "installed": [{"locale", "name", "licence"}], "installing": [{"locale", "done", "total"} (bytes)], "refreshing": bool, "errors": {locale or "" (the list): message} (the last failure of each), "index_override": string\|null (a test index in use instead of the pinned one), "network": bool (downloading on), "available": bool (a font store to install into)}` |
| `proof.removePack` | Remove Language Pack | no | `{"locale": string} — removes the installed pack. Opens nothing.` |

## readAloud

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `readAloud.next` | Next Sentence | no | `{}` |
| `readAloud.playPause` | Play/Pause | no | `{}` |
| `readAloud.previous` | Previous Sentence | no | `{}` |
| `readAloud.skipCitations` | Skip Citations and Bibliography | no | `{"value"?: bool}` |
| `readAloud.speed` | Reading Speed | no | `{"value": number (0.5…3, 1 = normal)}` |
| `readAloud.status` | Read Aloud Status | no | `{}` |
| `readAloud.stop` | Stop Reading | no | `{}` |

## references

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `references.addText` | Add Text | yes | `{"level": 0 (do not show) \| 1-9}` |
| `references.bibliography` | Bibliography | yes | `{"title"?: string}` |
| `references.caption` | Insert Caption | yes | `{"label"?: "Figure\|Table\|Equation\|any label", "text"?: string, "position"?: "below\|above", "excludeLabel"?: bool, "format"?: "ARABIC\|alphabetic\|ALPHABETIC\|roman\|ROMAN", "chapter"?: heading level 1-9, "separator"?: "-\|.\|:\|—\|–"}` |
| `references.citation` | Insert Citation | yes | `{"tag"?: string, "source"?: Source (added, or edited when its tag exists, and cited when no tag is given), "pages"?: string}` |
| `references.citationStyle` | Style | yes | `{"style": "APA\|Chicago\|GB/T 7714\|GOST (name sort)\|GOST (title sort)\|Harvard (Anglia)\|IEEE\|ISO 690 (author-date)\|ISO 690 (numerical)\|MLA\|SIST02\|Turabian" (Word's style names work too)}` |
| `references.convertNotes` | Convert Notes | yes | `{"to": "endnote" (footnotes become endnotes) \| "footnote" (endnotes become footnotes) \| "swap"}` |
| `references.endnote` | Insert Endnote | yes | `{"text"?: string, "mark"?: string (a custom mark instead of the number)}` |
| `references.footnote` | Insert Footnote | yes | `{"text"?: string, "mark"?: string (a custom mark instead of the number)}` |
| `references.index` | Insert Index | yes | `{"type"?: "indented\|runIn", "columns"?: 1-4, "rightAlign"?: bool, "tabLeader"?: "dot\|hyphen\|underscore\|none", "headings"?: bool (letter headings)} (replaces an existing index's settings)` |
| `references.markCitation` | Mark Citation | yes | `{"entry"?: string}` |
| `references.markEntry` | Mark Entry | yes | `{"entry"?: string (the selection), "subentry"?: string, "crossReference"?: "See …", "bookmark"?: page-range bookmark, "bold"?: bool, "italic"?: bool, "all"?: bool (Mark All: every paragraph's first match of "text" or the selection)}` |
| `references.nextFootnote` | Next Footnote | no | `{}` |
| `references.noteOptions` | Footnote and Endnote | yes | `{"kind"?: "footnote\|endnote", "pos"?: "pageBottom\|beneathText" (footnotes) \| "sectEnd\|docEnd" (endnotes), "numFmt"?: "decimal\|lowerRoman\|upperRoman\|lowerLetter\|upperLetter\|…", "numStart"?: 1-32767, "numRestart"?: "continuous\|eachSect\|eachPage" (each page: footnotes only), "scope"?: "document\|section", "footnoteFormat"?: …, "endnoteFormat"?: …} — no settings: the options in effect at the caret` |
| `references.notes` | Show Notes | no | `{}` |
| `references.removeToc` | Remove Table of Contents | yes | `{}` |
| `references.researcher` | Researcher | no | `{}` |
| `references.sources` | Manage Sources | yes | ``{"add"?: Source, "remove"?: tag, "import"?: path (a Word bibliography file, `b:Sources` / `Sources.xml`)} → list`` |
| `references.tableOfAuthorities` | Insert Table of Authorities | yes | `{}` |
| `references.tableOfFigures` | Insert Table of Figures | yes | `{"label"?: "Figure\|Table\|Equation" or a caption label of your own, "includeLabel"?: bool, "pageNumbers"?: bool, "rightAlign"?: bool, "tabLeader"?: "dot\|hyphen\|underscore\|none"}` |
| `references.toc` | Table of Contents | yes | `{"levels"?: 1-9, "title"?: string (at most 1024 characters), "pageNumbers"?: bool, "rightAlign"?: bool, "tabLeader"?: "dot\|hyphen\|underscore\|none", "hyperlinks"?: bool, "headingStyles"?: bool, "outlineLevels"?: bool, "tcFields"?: bool, "styleLevels"?: {style name: 1-9}} (replaces an existing table; {} updates it; while Track Changes is on only updates are available)` |
| `references.updateAuthorities` | Update Table | yes | `{}` |
| `references.updateFields` | Update Field | yes | `{"all"?: bool (the body and every header, footer, note and text box, wherever the caret is; default: the story the caret is in)}` |
| `references.updateFigures` | Update Generated Lists | yes | `{}` |
| `references.updateIndex` | Update Index | yes | `{}` |
| `references.updateToc` | Update Table | yes | `{}` |

## review

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `review.accept` | Accept | yes | `{"next"?: bool (then select the next change)}` |
| `review.acceptAll` | Accept All Changes | yes | `{"stopTracking"?: bool (also turn Track Changes off)}` |
| `review.acceptAndNext` | Accept and Move to Next | yes | `{}` |
| `review.addToDictionary` | Add to Dictionary | no | `{"word"?: string}` |
| `review.applySuggestion` | Change | yes | `{"text": string}` |
| `review.changes` | Reviewing Pane | no | `{}` |
| `review.combine` | Combine | yes | `{"path"?: string (revised document), "text"?: string (revised text), "original"?: string (original document; default: this one), "author"?: string (label changes with), "caseChanges"?: bool, "whiteSpace"?: bool, "formatting"?: bool (default true: differences count), "level"?: "word\|character" (default word, except a paragraph mostly made of CJK characters, which diffs by character unless "word" is given explicitly; character: paragraphs over 2000 characters fall back to word; see characterFallback/notHonoured), "showIn"?: "original\|revised\|new" (revised/new: an untitled document), "moves"\|"comments"\|"tables"\|"headersFooters"\|"textBoxes"\|"fields"?: bool (accepted; not honoured yet except tables and fields, always compared), "footnotes"?: bool (default true: compare footnotes and endnotes)}` |
| `review.comments` | Show Comments | no | `{}` |
| `review.compare` | Compare | yes | `{"path"?: string (revised document), "text"?: string (revised text), "original"?: string (original document; default: this one; refused under enforced tracked-changes protection), "author"?: string (label changes with), "caseChanges"?: bool, "whiteSpace"?: bool, "formatting"?: bool (default true: differences count), "level"?: "word\|character" (default word, except a paragraph mostly made of CJK characters, which diffs by character unless "word" is given explicitly; character: paragraphs over 2000 characters fall back to word; see characterFallback/notHonoured), "showIn"?: "original\|revised\|new" (revised/new: an untitled document), "moves"\|"comments"\|"tables"\|"headersFooters"\|"textBoxes"\|"fields"?: bool (accepted; not honoured yet except tables and fields, always compared), "footnotes"?: bool (default true: compare footnotes and endnotes)}; pre-existing tracked deletions in both inputs are accepted before diffing` |
| `review.deleteComment` | Delete | yes | `{"id"?: non-negative 32-bit JSON integer (omit to use the caret), "all"?: bool (every comment), "resolved"?: bool (every resolved comment, with its replies; wins over all)}` |
| `review.editComment` | Edit Comment | yes | `{"id": non-negative 32-bit JSON integer, "text": string (at most 10,000 paragraphs)}` |
| `review.editor` | Editor | no | `{}` |
| `review.hideInk` | Hide Ink | no | `{"value"?: bool}` |
| `review.ignoreAll` | Ignore All | no | `{}` |
| `review.issues` | Proofing Issues | no | `{}` |
| `review.language` | Language | yes | `{"lang"?: "en-US\|en-GB\|pl-PL\|fr-FR\|…" (BCP 47; default en-US), "noProof"?: bool, "detect"?: bool (detect language automatically, a preference), "default"?: bool (also the document's default and the saved language for future blank documents), "scope"?: "selection" (default) \| "document" (every run and paragraph mark of every story: body, headers, footers, notes, comments, text boxes, tables, glossary (skipped while Track Changes and Track Formatting are on); one undo step, selection unchanged; returns the selection's "anchor" and "focus" (the corners of a selected column or block), "scope":"document" and "glossarySkipped":true when the glossary was skipped)}` |
| `review.language.preferred` | Set as Default Language | no | `{"lang": "en-US\|en-GB\|pl-PL\|nl-NL\|…" (BCP 47)} — only the saved default proofing language, what future blank documents are written in, as Options › Language › Set as default does; the open document, the selection and the undo history don't change. Returns {"preferred": tag}.` |
| `review.markup` | Display for Review | no | `{}` |
| `review.newComment` | New Comment | yes | `{"text": string}` |
| `review.nextChange` | Next Change | no | `{}` |
| `review.nextComment` | Next | no | `{}` |
| `review.previousChange` | Previous Change | no | `{}` |
| `review.previousComment` | Previous | no | `{}` |
| `review.proofing` | Check Spelling as You Type | no | `{}` |
| `review.readAloud` | Read Aloud | no | `{"skipCitations"?: bool}` |
| `review.reject` | Reject | yes | `{"next"?: bool (then select the next change)}` |
| `review.rejectAll` | Reject All Changes | yes | `{"stopTracking"?: bool (also turn Track Changes off)}` |
| `review.rejectAndNext` | Reject and Move to Next | yes | `{}` |
| `review.reply` | Reply | yes | `{"id": non-negative 32-bit JSON integer, "text": string}` |
| `review.resolveComment` | Resolve | yes | `{"id"?: non-negative 32-bit JSON integer (a comment or reply; omit to use the caret), "value"?: bool (omit to toggle the whole thread)}` |
| `review.restrict` | Restrict Editing | yes | `{"mode"?: "none\|readOnly\|comments\|trackedChanges\|forms" (editing restriction; use "none" with "formatting": true for formatting-only protection), "formatting"?: bool (limit formatting to unlocked styles), "lockedStyles"?: [style id or name] (the styles that can't be applied; every other style is unlocked), "password"?: string (set when enforcing; required to stop a password-protected document), "stop"?: bool (true: stop protection), "exception"?: "add" (the selection stays editable for everyone) \| "remove" (exceptions touching the selection) \| "removeAll"} → state` |
| `review.showMarkup` | Show Markup | no | `{}` |
| `review.spelling` | Spelling & Grammar | no | `{"wrap"?: bool (default true; false stops at the end of the current story)}` |
| `review.suggestions` | Spelling Suggestions | no | `{"pos"?: Pos}` |
| `review.thesaurus` | Thesaurus | no | `{}` |
| `review.trackChanges` | Track Changes | yes | `{"value"?: bool (omit to toggle)}` |
| `review.trackingOptions` | Track Changes Options | no | `{"comments"?: bool, "ink"?: bool, "insertionsDeletions"?: bool, "formatting"?: bool, "balloons"?: "revisions\|inline\|commentsAndFormatting", "commentDisplay"?: "margin\|selected", "insertMark"?: "underline\|doubleUnderline\|bold\|italic\|strikethrough\|colorOnly\|none", "insertColor"?: "byAuthor" \| "RRGGBB", "deleteMark"?: "strikethrough\|doubleStrikethrough\|hidden\|caret\|hash\|underline\|doubleUnderline\|bold\|italic\|colorOnly\|none", "deleteColor"?: "byAuthor" \| "RRGGBB", "changedLines"?: "outside\|left\|right\|none", "changedLinesColor"?: "auto" \| "RRGGBB", "trackFormatting"?: bool, "moveFromMark"?: (as deleteMark; none = plain text, no colour), "moveFromColor"?: "byAuthor" \| "RRGGBB", "moveToMark"?: (as insertMark; none = plain text, no colour), "moveToColor"?: "byAuthor" \| "RRGGBB", "trackMoves"?: bool (the document's setting; off = a cut and paste is a deletion and an insertion, not a move)} → the options (omit all to read them)` |
| `review.wordCount` | Word Count | no | `{"includeTextBoxes"?: bool}` |

## select

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `select.addObject` | Add Object to Selection | no | `{"pos"?: Pos, "index"?: n, "objects"?: [Pos \| n]}  (n: its Selection Pane index; with no object selected yet, the first one becomes the selection)` |
| `select.all` | Select All | no | `{"whole"?: bool (default true: select the whole story; false: grow through the cell, row and table first)}` |
| `select.collapse` | Collapse Selection | no | `{"end"?: bool (default false: collapse to the start; true: to the end)}` |
| `select.column` | Column Selection | no | `{"anchor": Pos, "focus": Pos} \| {"from": {"page": n, "x": pt, "y": pt}, "to": {"page": n, "x": pt, "y": pt}, "story"?: StoryRef} \| {"on"?: bool} (no corners: toggle column selection mode, where the arrow keys extend the block)` |
| `select.dragUnit` | Extend Selection by Units | no | `{"unit": "word\|sentence\|line\|paragraph\|document", "start": Pos, "end": Pos, "pos": Pos}` |
| `select.extend` | Extend Selection | no | `{}` |
| `select.line` | Select Line | no | `{"pos"?: Pos}` |
| `select.member` | Select Canvas Member | no | ``{"index": n \| null}  (picks member `index` of the selected drawing canvas on its own: Shape Format, Size, Rotate, Alt Text, Delete, Cut and Copy then act on it, and Move or Resize and Nudge move it inside the canvas; null: the canvas itself again)`` |
| `select.objects` | Select Objects | no | `{"index"?: n}` |
| `select.paragraph` | Select Paragraph | no | `{}` |
| `select.range` | Select Range | no | `{"anchor": Pos, "focus": Pos}` |
| `select.sentence` | Select Sentence | no | `{}` |
| `select.similar` | Select Text with Similar Formatting | no | `{} → {"runs": n, "ranges": [{"anchor": Pos, "focus": Pos}, …] (at most 500, in document order), "truncated": bool (more runs matched than ranges returned; runs counts them all)}; selects only the first matching run in the current story; ranges refer to the original document; use select.range on each range, applying destructive edits in reverse document order` |
| `select.text` | Select Text | no | `{"text": string, "occurrence"?: n}` |
| `select.word` | Select Word | no | `{}` |

## shape

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `shape.alignText` | Align Text | yes | `{"anchor": "t\|ctr\|b"}  (top, middle, bottom of the box: for turned text, from the side its lines start on)` |
| `shape.breakLink` | Break Link | yes | `{}  (the text stops at the end of the selected box; the boxes after it go back to their own text)` |
| `shape.change` | Change Shape | yes | `{"kind": string}` |
| `shape.connect` | Connect Shapes | yes | `{"start"?: end, "end"?: end}  end: {"path": [..], "off": n, "site"?: n} (glue to that body shape's connection site; nearest one when omitted) \| {"x": pt, "y": pt, "page"?: n} (drag the end there: it glues to a shape's site within 12 pt, else stays free there) \| null (unglue). A plain line's ends only move to points: lines don't glue` |
| `shape.effects` | Shape Effects | yes | `{"merge"?: bool, "shadow"?: preset\|{"preset"?, "color"?: "RRGGBB", "transparency"?: %, "blur"?: pt, "distance"?: pt, "angle"?: deg}\|null, "glow"?: pt\|{"color"?: "RRGGBB", "size"?: pt, "transparency"?: %}\|null, "softEdge"?: pt\|null}  (merge true keeps each shape’s existing settings for keys omitted from shadow and glow objects unless a preset is chosen. shadow presets: offsetBottomRight, offsetBottom, offsetBottomLeft, offsetRight, offsetCenter, offsetLeft, offsetTopRight, offsetTop, offsetTopLeft; an omitted key is left as it is; applies to every shape in the selection)` |
| `shape.fill` | Shape Fill | yes | `{"color": "RRGGBB" \| null, "transparency"?: %} \| {"gradient": {"stops": [{"pos": %, "color": "RRGGBB", "transparency"?: %}], "type"?: "linear\|radial\|rectangular\|path", "angle"?: deg, "focus"?: [l, t, r, b], "tile"?: [l, t, r, b], "scaled"?: bool, "rotateWithShape"?: bool}}  (tile: percent insets of the gradient's area; scaled: a linear angle scaled with the shape; a colour alone keeps the shape's transparency; angle: linear only, 0 = left to right, 90 = top to bottom; focus: percent insets of where a radial, rectangular or path gradient starts; applies to every selected shape, text box and canvas background)` |
| `shape.link` | Create Link | yes | `{"target": Pos \| n}  (the empty text box the selected box's text continues in: its position, or its Selection Pane index)` |
| `shape.outline` | Shape Outline | yes | `{"color"?: "RRGGBB" \| null, "width"?: pt, "dash"?: "solid\|dot\|dash\|lgDash\|dashDot\|lgDashDot\|lgDashDotDot\|sysDash\|sysDot\|sysDashDot\|sysDashDotDot", "cap"?: "flat\|rnd\|sq"}  (a selected drawing canvas: its border)` |
| `shape.rotation` | Rotation | yes | `{"degrees": number, "flipH"?: bool, "flipV"?: bool}  (rotates the selected shapes, text boxes, and drawing canvases, or the active text box)` |
| `shape.size` | Size | yes | `{"width"?: pt, "height"?: pt, "lockAspect"?: bool, "scale"?: percent} (resizes the selected shapes, text boxes, and drawing canvases, or the active text box)` |
| `shape.textDirection` | Text Direction | yes | `{"dir": "horz\|vert\|vert270\|wordArtVert"}  (horizontal, rotate all text 90°, 270°, stacked; the selected text box or the one the caret is in)` |

## smartArt

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `smartArt.addShape` | Add Shape | yes | `{"after"?: item index (default: the last), "text"?: string, "below"?: bool (a sub-item instead of the next item)}` |
| `smartArt.colors` | Change Colors | yes | `{"variant": "accent1\|accent2\|accent3\|accent4\|accent5\|accent6\|colorful"} (the items' own colours are dropped)` |
| `smartArt.demote` | Demote | yes | `{"index"?: item index (default: the last)} (the item and the items under it move down a level)` |
| `smartArt.itemColor` | Item Color | yes | `{"index"?: item index (default: the last), "color"?: "RRGGBB" (none: the style's colour)}` |
| `smartArt.items` | Edit Items | yes | `{"items": [string \| {"text": string, "level"?: 0-7, "color"?: RRGGBB}]} (replaces the outline)` |
| `smartArt.layout` | Change Layout | yes | `{"layout": "basicList\|process\|cycle\|hierarchy\|pyramid\|radial\|matrix\|venn"}` |
| `smartArt.promote` | Promote | yes | `{"index"?: item index (default: the last)} (the item and the items under it move up a level)` |
| `smartArt.reset` | Reset Graphic | yes | `{} (back to the default colours; the items and layout stay)` |
| `smartArt.textPane` | Text Pane | no | `{"value"?: bool} (no value: show or hide the Text Pane)` |

## styles

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `styles.addToGallery` | Add to Style Gallery | yes | `{"style": string (name or id), "value"?: bool (default true)}` |
| `styles.apply` | Apply Styles | no | `{"style"?: string (name or id)}` |
| `styles.copyFrom` | Copy Styles | yes | `{"path": string, "data"?: base64, "styles": [name or id]} → {"added", "replaced", "skipped"}` |
| `styles.create` | Create a Style | yes | `{"name": string, "basedOn"?: string (existing style name or ID, default Normal), "fromSelection"?: bool}` |
| `styles.delete` | Delete Style | yes | `{"style": string (name or id; custom styles only)}` |
| `styles.inspect` | Inspect Styles at Selection | no | `{}` |
| `styles.inspector` | Style Inspector | no | `{"value"?: bool (show/hide the pane)}` |
| `styles.inspectorClear` | Clear Formatting Level | yes | `{"level": "paragraphStyle\|paragraphFormatting\|characterStyle\|characterFormatting"}` |
| `styles.list` | Styles | no | `{}` |
| `styles.manage` | Manage Styles | no | `{"sort"?: "recommended\|alphabetical"} → [{id, name, type: "paragraph\|character\|linked\|table", builtIn, inGallery, hidden, basedOn, priority, format}]` |
| `styles.modify` | Modify Style | yes | `{"style": string, "chr"?: CharProps, "para"?: ParaProps (camelCase fields, e.g. "spaceBefore" in points and "pageBreakBefore"), "name"?: string, "next"?: string (paragraph style name or ID)}` |
| `styles.organizer` | Organizer | no | `{"path"?: string, "data"?: base64} → {"document": [style], "file"?: {"path", "styles": [style]}}` |
| `styles.pane` | Styles Pane | no | `{}` |
| `styles.rename` | Rename Style | yes | `{"style": string (name or id; custom styles only), "name": string}` |
| `styles.setDefault` | New Documents Based on This Template | no | `{"style": string (id or name), "scope"?: "document" (this document only) \| "new" (this document and all new documents based on the Normal template; the default)} — the style, with the styles it is based on, its next and linked styles and the lists it uses, saved for new documents ("document" changes nothing)` |
| `styles.setVisibility` | Show or Hide Style | yes | `{"style": string, "gallery"?: bool (Styles gallery, w:qFormat), "hidden"?: bool (hidden from style lists, w:semiHidden)}` |
| `styles.updateToMatch` | Update Style to Match Selection | yes | `{"style"?: string}` |

## table

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `table.altText` | Alt Text | yes | `{"text"?: string, "title"?: string} (empty clears)` |
| `table.autofit` | AutoFit | yes | `{"mode": "contents\|window\|fixed"}` |
| `table.borderPainter` | Border Painter | yes | `{}` |
| `table.borders` | Borders | yes | `{"kind": "all\|outside\|inside\|none\|top\|bottom\|left\|right", "width"?: pt, "color"?: "RRGGBB"}` |
| `table.cellAlign` | Alignment | yes | `{"value": "topLeft\|topCenter\|…\|bottomRight"}` |
| `table.cellMargins` | Cell Margins | yes | `{"top"?, "left"?, "bottom"?, "right"? (pt)}` |
| `table.columnWidth` | Table Column Width | yes | `{"width": pt} (every column the selection covers, the caret cell's without one; the table's preferred width is cleared so the columns get exactly this)` |
| `table.deleteCells` | Delete Cells | yes | `{}` |
| `table.deleteColumn` | Delete Columns | yes | `{}` |
| `table.deleteRow` | Delete Rows | yes | `{}` |
| `table.deleteStyle` | Delete Table Style | yes | `{"style"?: string (default: the current table's)}` |
| `table.deleteTable` | Delete Table | yes | `{}` |
| `table.distributeColumns` | Distribute Columns | yes | `{}` |
| `table.distributeRows` | Distribute Rows | yes | `{}` |
| `table.draw` | Draw Table | yes | `{"page": n, "x0": pt, "y0": pt, "x1": pt, "y1": pt, "story"?: StoryRef} (a pen stroke in page points, 0-based page: a rectangle at least 12 pt each way outside any table inserts a one-cell table of that size at the paragraph under its start; a straight vertical or horizontal line inside a table splits the cells it crosses there. In the app the button turns the pen on.)` |
| `table.eraser` | Eraser | yes | `{"page": n, "x": pt, "y": pt} (removes the border between two cells within 4 pt of the point: cells that make one rectangle merge, including cells merged down the same rows; otherwise the border is hidden along the whole edge. In the app the button turns the eraser on.)` |
| `table.fitColumn` | AutoFit Column by Double-Clicking | yes | `{"page": n, "x": pt, "y": pt, "reach"?: pt} (a double-click on a column border: the column left of it fits its contents and the columns right of it keep their widths, moving with the border, so the table narrows or widens (up to the right margin), as in Word)` |
| `table.formula` | Formula | yes | `{"formula"?: "=SUM(ABOVE)"}` |
| `table.fromText` | Convert Text to Table | yes | `{"separator"?: "tab\|comma\|paragraph\|other", "char"?: string (with other), "columns"?: n, "autofit"?: "initial\|fixed\|contents\|window", "width"?: pt (initial column width, 0 = Auto, at most 1584)}` |
| `table.insertAt` | Insert Row or Column by Clicking | yes | `{"page": n, "x": pt, "y": pt, "reach"?: pt} (a click on a table's insert button: left of a row border adds a row there, above a column border a column; the new row or column is selected, as in Word)` |
| `table.insertColumnLeft` | Insert Left | yes | `{}` |
| `table.insertColumnRight` | Insert Right | yes | `{}` |
| `table.insertRowAbove` | Insert Above | yes | `{}` |
| `table.insertRowBelow` | Insert Below | yes | `{}` |
| `table.look` | Table Style Options | yes | `{"headerRow"?: bool, "totalRow"?: bool, "bandedRows"?: bool, "firstColumn"?: bool, "lastColumn"?: bool, "bandedColumns"?: bool}` |
| `table.merge` | Merge Cells | yes | `{}` |
| `table.modifyStyle` | Modify Table Style | yes | `{"style"?: string (default: the current table's), "name"?: string, "basedOn"?: string, "<part>"?: Part for each part name (wholeTable, headerRow\|firstRow, lastRow\|totalRow, firstColumn\|firstCol, lastColumn\|lastCol, bandedRows\|band1Horz, band2Horz, bandedColumns\|band1Vert, band2Vert, nwCell, neCell, swCell, seCell), "part"?: part name (the Part fields then sit at the top level), "parts"?: [Part & {"part": name}], "bandSize"?: n (rows per band), "para"?: ParaProps, "apply"?: bool} where Part = {"fill"?: "RRGGBB" \| null, "font"?: string \| null (null or "": inherited), "size"?: pt, "bold"?: bool, "italic"?: bool, "underline"?: bool \| "single" \| "double" \| "thick" \| "words" \| "dotted" \| "dash" \| "wave" \| "none", "color"?: "RRGGBB" \| null, "align"?: "left" \| "center" \| "right" \| "justify" \| null, "vAlign"?: "top" \| "center" \| "bottom" \| null, "cellAlign"?: "topLeft" \| "topCenter" \| "topRight" \| "centerLeft" \| "center" \| "centerRight" \| "bottomLeft" \| "bottomCenter" \| "bottomRight" \| null (both alignments), "borders"?: bool \| null (true: single lines on every edge, false: none, null: inherit) \| Edges \| [Edges], "borderColor"?: "RRGGBB", "borderWidth"?: pt} and Edges = {"edges"?: "all" \| "none" \| "outside" \| "inside" \| "top" \| "bottom" \| "left" \| "right" \| "insideH" \| "insideV" (default all), "style"?: "single" \| "double" \| "dotted" \| "dashed" \| "dotDash" \| "thick" \| "triple" \| "wave" \| "none", "width"?: pt, "color"?: "RRGGBB" \| null}` |
| `table.moveDrag` | Move Table by Dragging | yes | `{"page": n, "x": pt, "y": pt, "toX": pt, "toY": pt, "reach"?: pt} (a drag from the move handle past a table's top-left corner (top-right in a right-to-left table): the table floats where it's dropped, the text wrapping around it; tables in the main text only)` |
| `table.newStyle` | New Table Style | yes | `{"name": string, "basedOn"?: string, "<part>"?: Part for each part name (wholeTable, headerRow\|firstRow, lastRow\|totalRow, firstColumn\|firstCol, lastColumn\|lastCol, bandedRows\|band1Horz, band2Horz, bandedColumns\|band1Vert, band2Vert, nwCell, neCell, swCell, seCell), "part"?: part name (the Part fields then sit at the top level), "parts"?: [Part & {"part": name}], "bandSize"?: n (rows per band), "para"?: ParaProps, "apply"?: bool} where Part = {"fill"?: "RRGGBB" \| null, "font"?: string \| null (null or "": inherited), "size"?: pt, "bold"?: bool, "italic"?: bool, "underline"?: bool \| "single" \| "double" \| "thick" \| "words" \| "dotted" \| "dash" \| "wave" \| "none", "color"?: "RRGGBB" \| null, "align"?: "left" \| "center" \| "right" \| "justify" \| null, "vAlign"?: "top" \| "center" \| "bottom" \| null, "cellAlign"?: "topLeft" \| "topCenter" \| "topRight" \| "centerLeft" \| "center" \| "centerRight" \| "bottomLeft" \| "bottomCenter" \| "bottomRight" \| null (both alignments), "borders"?: bool \| null (true: single lines on every edge, false: none, null: inherit) \| Edges \| [Edges], "borderColor"?: "RRGGBB", "borderWidth"?: pt} and Edges = {"edges"?: "all" \| "none" \| "outside" \| "inside" \| "top" \| "bottom" \| "left" \| "right" \| "insideH" \| "insideV" (default all), "style"?: "single" \| "double" \| "dotted" \| "dashed" \| "dotDash" \| "thick" \| "triple" \| "wave" \| "none", "width"?: pt, "color"?: "RRGGBB" \| null}` |
| `table.properties` | Properties | yes | `{"align"?: "left\|center\|right", "rtl"?: bool, "width"?: pt\|null, "widthPct"?: percent, "indent"?: pt, "rowHeight"?: pt\|null, "rowHeightRule"?: "atLeast\|exact", "allowBreak"?: bool, "headerRow"?: bool, "columnWidth"?: pt, "cellWidth"?: pt\|null, "valign"?: "top\|center\|bottom", "wrapping"?: "none\|around"} (row, column and cell settings apply to the selected rows, columns and cells, or the caret's; without settings it returns the caret's current ones)` |
| `table.quick` | Quick Tables | yes | `{"kind"?: "calendar\|tabular\|matrix"}` |
| `table.repeatHeader` | Repeat Header Rows | yes | `{}` |
| `table.resizeDrag` | Resize Table by Dragging | yes | ``{"page": n, "x": pt, "y": pt, "toX": pt, "toY": pt, "shift"?: bool, "ctrl"?: bool, "reach"?: pt} (a mouse drag in page points, 0-based page, starting on a table border or the resize handle: a column border moves (the column to its right gives or takes the difference, so the table keeps its width; with ctrl the columns right of it share it in proportion; with shift, or on the table's right edge, only the column left of it changes); the table's left edge moves a left-aligned table's indent, the first column making up the difference (a centred or right-aligned table keeps its alignment: only the first column changes); with cells of the table selected, a border of theirs moves only in their rows; a row's bottom border sets that row's height; the handle just outside the bottom-right corner scales every column and the rows on that page. A right-to-left table's are mirrored: its right edge is its start, the column left of a border makes up the difference, and the handle is past its bottom-left corner. `reach` (default 3) is how near the start has to be.)`` |
| `table.rowHeight` | Table Row Height | yes | `{"height": pt, "rule"?: "atLeast\|exact"} (every row the selection covers, the caret's without one)` |
| `table.rtl` | Right-to-Left Table | yes | `{"value"?: bool} (true: the first column stands at the right; without a value it toggles)` |
| `table.selectAt` | Select Table Cells by Clicking | no | ``{"page": n, "x": pt, "y": pt, "toX"?: pt, "toY"?: pt, "reach"?: pt, "extend"?: bool, "anchorRow"?: n} (a click in page points, 0-based page, on a selection area of a table in the caret's story: just above a column selects the column, left of a row the row, along a cell's left edge inside it the cell, the move handle past the top-left corner (top-right in a right-to-left table) the table; with toX/toY (a drag) every column, row or cell from there to that point; the page margin beside a table (its leading side: right for a right-to-left table) is a row area too, and `extend` (Shift+click) on one takes the rows from the selected ones' anchor, or from row `anchorRow` (0-based) when given, so a drag keeps its press's anchor. `reach` (default 3) is the column borders' resize reach, which the cell areas keep clear of.)`` |
| `table.selectCell` | Select Cell | no | `{}` |
| `table.selectColumn` | Select Column | no | `{}` |
| `table.selectRow` | Select Row | no | `{}` |
| `table.selectTable` | Select Table | no | `{}` |
| `table.shading` | Shading | yes | `{"color": "RRGGBB" \| null}` |
| `table.sort` | Sort | yes | `{"column"?: non-negative JSON integer (0-based, default 0; must name a column in the table), "descending"?: bool, "header"?: bool} (tables with vertically merged cells cannot be sorted)` |
| `table.split` | Split Cells | yes | `{"columns"?: n (2), "rows"?: n (1), "mergeFirst"?: bool (true: several selected cells are merged first)}` |
| `table.splitTable` | Split Table | yes | `{}` |
| `table.style` | Table Styles | yes | `{"style": string}` |
| `table.textDirection` | Text Direction | yes | `{"value"?: "horizontal\|down\|up"} (default: the next direction after the caret cell's, like Word's button)` |
| `table.toText` | Convert to Text | yes | `{"separator"?: "tab\|comma\|paragraph\|other", "char"?: string (with other)} (the selected rows, or the whole table)` |
| `table.viewGridlines` | View Gridlines | no | `{"value"?: bool}` |

## text

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `text.backTab` | Shift+Tab | yes | `{}` |
| `text.backspace` | Backspace | yes | `{}` |
| `text.columnBreak` | Column Break | yes | `{}` |
| `text.copyright` | Copyright Sign | yes | `{}` |
| `text.delete` | Delete | yes | `{}` |
| `text.deleteSentenceBack` | Delete Previous Sentence | yes | `{}` |
| `text.deleteWordBack` | Delete Previous Word | yes | `{}` |
| `text.deleteWordForward` | Delete Next Word | yes | `{}` |
| `text.ellipsis` | Ellipsis | yes | `{}` |
| `text.emDash` | Em Dash | yes | `{}` |
| `text.insert` | Type Text | yes | `{"text": string, "raw"?: bool, "paragraphs"?: bool} (paragraphs: each line a paragraph, one undo step, at most 10000 lines)` |
| `text.insertTab` | Tab Character | yes | `{}` |
| `text.lineBreak` | Line Break | yes | `{}` |
| `text.nbHyphen` | Nonbreaking Hyphen | yes | `{}` |
| `text.nbsp` | Nonbreaking Space | yes | `{}` |
| `text.newParagraph` | New Paragraph | yes | `{}` |
| `text.optionalHyphen` | Optional Hyphen | yes | `{}` |
| `text.overtype` | Overtype | no | `{"value"?: bool (default: toggle)}` |
| `text.pageBreak` | Page Break | yes | `{}` |
| `text.registered` | Registered Sign | yes | `{}` |
| `text.tab` | Tab | yes | `{}` |
| `text.toggleUnicode` | Toggle Unicode Character | yes | `{}` |
| `text.trademark` | Trademark Sign | yes | `{}` |
| `text.typeCode` | Type Character Code | yes | `{"code": string (decimal digits as typed on the keypad, e.g. "0233"), "ansi"?: 874 \| 1250–1258 (the leading-0 code page, default 1252), "oem"?: 437 \| 737 \| 850 \| 852 \| 857 \| 866 (default from the locale)}` |

## tools

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `tools.attachTemplate` | Attach Template | yes | `{"path": string, "linkStyles"?: bool, "update"?: bool (update the styles from it now), "data"?: base64 (the template's bytes, for "update")}` |
| `tools.autocorrect` | AutoCorrect Options | no | `{"enabled"?: bool (all of AutoCorrect), "replaceText"\|"twoInitialCaps"\|"capSentences"\|"capCells"\|"capDays"\|"capsLock"\|"smartQuotes"\|"fractions"\|"ordinals"\|"dashes"\|"links"\|"bullets"\|"numbering"\|"borderLines"?: bool, "boldItalic"?: bool (*bold* and _italic_ with real formatting; default false), "tabIndent"?: bool (Set left- and first-indent with tabs and backspaces; default false), "headingStyles"?: bool (Built-in Heading styles; default false), "doubleSpacePeriod"?: bool (Add a period with double-space; default false), "autoAddFirstLetter"\|"autoAddInitialCaps"?: bool (Automatically add words to the exception lists when an automatic capital is undone; default true), "add"?: {"from": string, "to": string} (adds or replaces an entry), "delete"?: string (an entry's "from", built in or added), "addException"?: string, "deleteException"?: string, "addInitialCapsException"?: string (keeps TWo INitial CApitals, like "IDs"), "deleteInitialCapsException"?: string} → options, entries and exceptions` |
| `tools.customizeKeyboard` | Customize Keyboard | no | `{"command"?: id (its keys), "key"?: "Mod+Shift+K" (the command it runs), "assign"?: {"command": id, "key": string}, "remove"?: {"command": id, "key": string}, "reset"?: true (built-in keys only)} → {custom: {assigned: {key: id}, removed: [key]}, …}; no params opens the dialog` |
| `tools.customizeRibbon` | Customize Ribbon | no | `{"hide"?: tab, "show"?: tab, "newTab"?: {"name"?, "after"?: tab}, "newGroup"?: {"tab", "name"?}, "add"?: {"tab", "group", "command", "after"?: id}, "remove"?: {"tab", "group"?, "command"?}, "rename"?: {"tab", "group"?, "to"}, "move"?: {"tab", "group"?, "command"?, "by": int}, "qatAdd"?: id, "qatRemove"?: id, "qatMove"?: {"command", "by": int}, "reset"?: true \| "ribbon" \| "qat", "layout"?: object} → {tabs: [{name, custom?, hidden?, groups?: [{name, commands}]}], qat: [id]}; only custom tabs and groups can be renamed or removed (built-in tabs can be hidden and moved); no params opens the dialog` |
| `tools.detachTemplate` | Detach Template | yes | `{}` |
| `tools.linkStyles` | Automatically Update Document Styles | yes | `{"value"?: bool (default: toggle)}` |
| `tools.macros` | Macros | no | `{"run"?: name, "define"?: {"name": string, "steps": [{"command", "params"}]}, "delete"?: name}` |
| `tools.recordMacro` | Record Macro | no | `{"name"?: string} (call again to stop)` |
| `tools.search` | Search | no | `{"query"?: string} → {matches: [{id, label, location, shortcut}]} (every word of the query in the label, location or id; at most 50); no query opens the Search box` |
| `tools.templates` | Templates and Add-ins | no | `{} → {"template": path\|null, "linkStyles": bool} (from the ribbon, the app shows the dialog)` |
| `tools.updateStyles` | Update Styles from Template | yes | ``{"path"?: string (default: the attached template), "data"?: base64 (the file's bytes; `path` then only names it)} → {"added", "replaced"}`` |

## view

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `view.accessibilityPane` | Accessibility Pane | no | `{"value"?: bool}` |
| `view.altTextPane` | Alt Text Pane | no | `{"value"?: bool}` |
| `view.arrangeAll` | Arrange All | no | `{}` |
| `view.commentsPane` | Comments Pane | no | `{}` |
| `view.darkMode` | Switch Modes | no | `{}` |
| `view.draft` | Draft | no | `{}` |
| `view.fieldCodes` | Field Codes | no | `{"value"?: bool}` |
| `view.focus` | Focus | no | `{"value"?: bool}` |
| `view.formatShapePane` | Format Shape Pane | no | `{"value"?: bool}` |
| `view.fullScreen` | Full Screen | no | `{"value"?: bool}` |
| `view.fullScreenView` | Full Screen View | no | `{"value"?: bool}` |
| `view.gridlines` | Gridlines | no | `{"value"?: bool}` |
| `view.hideWhiteSpace` | Hide White Space | no | `{"value"?: bool}` |
| `view.immersive` | Immersive Reader | no | `{}` |
| `view.interfaceTheme` | Interface Theme | no | `{"value"?: "light" \| "dark" \| "system"; without it, toggles light and dark}` |
| `view.markdownSource` | Markdown Source | yes | `{"value"?: bool}` |
| `view.markdownSourceText` | Markdown Source Text | yes | `{"text"?: string (up to 2 MB), "caret"?: integer >= 0}` |
| `view.marks` | Show/Hide ¶ | no | `{}` |
| `view.multiplePages` | Multiple Pages | no | `{}` |
| `view.navigationPane` | Navigation Pane | no | `{}` |
| `view.newWindow` | New Window | no | `{}` |
| `view.numeral` | Numerals | no | `{"value"?: "arabic\|hindi\|context\|system"}` |
| `view.onePage` | One Page | no | `{}` |
| `view.outline` | Outline | no | `{}` |
| `view.pageWidth` | Page Width | no | `{}` |
| `view.paperColor` | Screen Paper Color | no | `{"value": "document" \| "green" \| "cream" \| "gray"}` |
| `view.printLayout` | Print Layout | no | `{}` |
| `view.readColumnWidth` | Reading Column Width | no | `{"value": "auto" \| "narrow" \| "medium" \| "wide" \| "page"}` |
| `view.readLineSpacing` | Reading Line Spacing | no | `{"value": "document" \| 1.0 \| 1.25 \| 1.5 \| 2.0}` |
| `view.readMode` | Read Mode | no | `{}` |
| `view.readPageColor` | Reading Page Color | no | `{"value": "none" \| "sepia" \| "inverse"}` |
| `view.readTextSize` | Reading Text Size | no | `{"value": percent (75–150)}` |
| `view.ruler` | Ruler | no | `{}` |
| `view.sideBySide` | View Side by Side | no | `{"value"?: bool, "window"?: id of the other window (optional when one other window is open)}` |
| `view.sideToSide` | Side to Side | no | `{}` |
| `view.split` | Split | no | `{}` |
| `view.state` | View State | no | `{}` |
| `view.stylesPane` | Styles Pane | no | `{}` |
| `view.stylesPaneDock` | Styles Pane Position | no | `{"dock"?: "left" \| "right" \| "float"}` |
| `view.switchWindows` | Switch Windows | no | `{"id"?: n (make this open document the active one), "window"?: n (make this open window the active one)} → {"documents": [{"id", "title", "path", "dirty", "active"}]} in the order they were opened` |
| `view.syncScroll` | Synchronous Scrolling | no | `{"value"?: bool}` |
| `view.textSmoothing` | Screen Text Smoothing | no | `{"value": "system" \| "grayscale" \| "subpixel"}` |
| `view.vertical` | Vertical | no | `{}` |
| `view.webLayout` | Web Layout | no | `{}` |
| `view.zoom` | Zoom | no | `{"value": percent (10-500) \| "pageWidth" \| "onePage" \| "multiplePages"}` |
| `view.zoom100` | 100% | no | `{}` |
| `view.zoomIn` | Zoom In | no | `{}` |
| `view.zoomOut` | Zoom Out | no | `{}` |

## wordArt

| Command | Action | Mutates | Parameters |
|---|---|---|---|
| `wordArt.style` | Decorative Text Styles | yes | `{"style": "solid"\|"outlined"\|"hollow"\|"gradient"\|"shadowed"\|"glowing"\|"reflected"\|"sunset"}` |
| `wordArt.textFill` | Text Fill | yes | `{"fill": "RRGGBB"\|"none"\|{"gradient": ["RRGGBB", …], "angle"?: deg}\|null}` |
| `wordArt.textOutline` | Text Outline | yes | `{"color"?: "RRGGBB"\|null, "width"?: pt} or {"outline": "none"\|null}` |
| `wordArt.transform` | Transform | yes | `{"preset": "textArchUp"\|"textArchDown"\|"textCircle"\|"textWave1"\|"textSlantUp"\|"textSlantDown"\|"textInflate"\|"textDeflate"\|"textChevron"\|"textChevronInverted"\|"textTriangle"\|"textTriangleInverted"\|… (any DrawingML preset text warp)\|"none", "adj"?: n (the preset's adjust value)}` |
