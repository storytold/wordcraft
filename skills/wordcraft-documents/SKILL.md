---
name: wordcraft-documents
description: Create, edit, inspect and export documents when the user asks to work with WordCraft through its CLI or MCP tools. Use for document tasks, not for development of WordCraft itself.
---

# WordCraft documents

Use the CLI for a repeatable job on files. Use MCP to inspect and adjust a document over several calls or to
work in an authorized window. A skill supplies instructions only. Check which interface is available before editing.

## Choose a document

- With the CLI, run `wordcraft-cli commands --json` for command IDs and parameters. Use the installed binary's
  `run --help` for flags. A job starts from a template or a file. Relative input and save paths in a script
  resolve against the script's folder.
- For a headless MCP session, register the absolute path of `wordcraft-cli` as a stdio server with arguments
  `mcp --headless --automation-read-root INPUT --automation-write-root OUTPUT`. Substitute existing, authorized
  directories using absolute paths. For an open window, follow the
  [window and folder setup](https://github.com/storytold/wordcraft/blob/main/docs/mcp.md) instead.
- With MCP, use `list_documents` to identify a document already open, `open_document` with its input `path`,
  or `new_document` with a `template` such as `blank`. Keep the returned numeric `id`. Pass it as `doc` on
  subsequent calls that support it. Another document can become active between calls.
- Inspect an existing file before editing. Check the relevant paragraphs, styles, table cells, section
  boundaries, header and footer parts, comments and tracking state. Work on a copy unless the user requested
  an in-place edit. Keep the original format's limitations in mind, especially when converting to plain text.

## Create a structured document

Match section breaks to changes in page layout or headers. Use named paragraph styles for headings and body
text. Use a table for related values and a page number field for running numbers. On existing documents check
the target section and linked headers or footers before changing them.

For example, save this job as `brief.json` in a fresh working folder and run
`wordcraft-cli run --script brief.json --print`. Check the exit status and read warnings in the command results.

```json
{
  "template": "blank",
  "commands": [
    {"command":"text.insert","params":{"text":"Orchard survey"}},
    "para.heading1",
    "text.newParagraph",
    "para.normal",
    {"command":"text.insert","params":{"text":"The team counted 12 trees."}},
    "text.newParagraph",
    {"command":"insert.spreadsheet","params":{"values":[["Plot","Trees"],["East",7],["West",5]],"header":true}},
    {"command":"insert.pageNumber","params":{"position":"bottom","align":"right"}}
  ],
  "save": ["brief.docx"]
}
```

With MCP, use `list_commands` to check availability. Send each command through `execute` with its `command`,
`params` and the target `doc`. For a populated table, `insert_table` also accepts `values` and `header` directly.
Inspect the selection after inserting a table or entering a header. Further typing could land in a cell or another story.

## Edit a specific passage

Start with `wordcraft-cli inspect brief.docx` or MCP `inspect_document`. Locate a unique passage in context.
If it repeats, choose the intended occurrence and check the returned selection before replacing it.
Positions use UTF-8 bytes. An inline object occupies three bytes in the document even when its displayed
text has a different length. Use the reported object offsets and selection positions for ranges.

In the example, change the survey team to a crew and emphasize the count. The following shell commands use
a fresh output name and assume the two phrases are unique.

```sh
wordcraft-cli run --file brief.docx --print \
  --cmd 'select.text={"text":"The team"}' \
  --cmd 'text.insert={"text":"The crew"}' \
  --cmd 'select.text={"text":"12 trees"}' \
  --cmd 'format.bold={"value":true}' \
  --save revised.docx
```

For the same edit over MCP, call `select_text` with `text` set to `The team`. Confirm that the selection
covers the opening words of the body paragraph. Call `execute` with `command` set to `text.insert` and
`params` set to `{"text":"The crew"}`. Select `12 trees` afresh and execute `format.bold` with
`{"value":true}`. An explicit value avoids toggling existing bold off. If a call's outcome is unknown,
inspect the document before retrying. Headless typing can apply AutoCorrect. See the
[headless typing options](https://github.com/storytold/wordcraft/blob/main/docs/mcp.md#autocorrect-in-headless-typing)
when literal input matters.

## Verify and deliver

1. Read the updated structure with `inspect_document`. For this example check the Heading 1 style, revised
   paragraph, bold range, two columns with counts 7 and 5, and a PAGE field in the footer. Compare untouched
   content with the baseline. A field's saved result may differ from its value on another page.
2. Use `render_page` with `doc` and a one-based `page` to inspect the affected pages. Check line wraps,
   table edges, page breaks and running numbers. Check adjacent pages when text shifts.
3. Save the editable result with `save_document` using `doc` and a new `path` inside the write root. Reopen
   the saved copy where read access permits. Opening an already open path can return the live document.
   A separate CLI invocation reads the saved file. Only export the formats the user requested.

For the CLI example, check the saved copy and produce a PDF with the following commands.

```sh
wordcraft-cli inspect revised.docx
wordcraft-cli render revised.docx page-1.png --page 1 --scale 1 --strict
wordcraft-cli convert revised.docx revised.pdf --strict
```

View the PNG. Strict rendering checks for missing glyphs and pictures, but cannot judge layout. On a refusal,
report the missing content and resolve it before claiming a complete export. Report the paths delivered,
the checks performed and any remaining conversion or verification gaps.
