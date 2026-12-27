# Using WordCraft

[Guide languages](README.md) · [English source](usage.md)

These instructions use English desktop labels from revision `0f20d22bc`.
Use your browser's Find to look for a command name on this page.

- [Open and save a document](#open-and-save-a-document)
- [Select, copy and paste](#select-copy-and-paste)
- [Turn headings into a table of contents](#turn-headings-into-a-table-of-contents)
- [Set up a page and insert a table or picture](#set-up-a-page-and-insert-a-table-or-picture)
- [Review a draft](#review-a-draft)
- [Make letters from a recipient list](#make-letters-from-a-recipient-list)
- [Print or export a PDF](#print-or-export-a-pdf)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Settings and further help](#settings-and-further-help)

## Open and save a document

1. Choose **File › Open** and browse for a document.
2. To keep the original, choose **File › Save As** before editing. Pick a
   different name or folder and check the file type.
3. Use **File › Save** as you work. For a new document, choose a location on
   the first save. After converting formats, reopen the copy to check layout
   and formatting before relying on it.

On the web, the browser handles file selection and saving. Check where the
browser saved the file before closing the tab. For help after a crash on
desktop, see [Document recovery](../recovery.md).

## Select, copy and paste

Drag across the text, or hold Shift and use the arrow keys to extend a
selection. On **Home**, choose **Copy** to leave the original in place or
**Cut** to move it. Click the destination and choose **Paste**. To leave
source formatting behind, open the **Paste** menu and choose **Keep Text Only**.

For emphasis, select a few words and choose **Home › Bold** or **Italic**.
For headings, use a paragraph style so WordCraft can find the heading again.

## Turn headings into a table of contents

1. Click in a chapter title and choose **Home › Styles › Heading 1**. Use
   **Heading 2** for the titles of sections inside it.
2. Place the caret where the list should start. Choose **References › Table of
   Contents** and select an automatic table.
3. After changing headings or page breaks, click in the table and choose
   **References › Update Table**. Check the titles and page numbers.

For citations and bibliographies, see [Using Zotero](../zotero.md).

## Set up a page and insert a table or picture

Use **Layout › Margins** for the space around the text and **Layout ›
Orientation** to switch between portrait and landscape. Check the result
in **File › Print** before sizing a wide table.

- Choose **Insert › Table** and pick the number of columns and rows on the
  grid. Type in the first cell. Tab selects the contents of the next cell,
  so typing replaces them. Tab in the last cell adds a row.
- Place the caret in the document and choose **Insert › Pictures** to pick
  an image. Select the inserted picture to see its formatting controls.

## Review a draft

Select the passage and choose **Review › New Comment**. Enter the note in
the comment field. In the Comments pane, Ctrl+Enter (Command+Enter on macOS)
commits an edit to a comment. Click back in the document to resume writing.

To record revisions, turn on **Review › Track Changes** before editing.
Use **Review › Accept** or **Reject** to decide what to keep. Turning off
tracking leaves earlier revisions to be reviewed.

## Make letters from a recipient list

1. Prepare a CSV file with column names in the first row and one recipient
   per row. For example, put `Name` in the first row and two different names
   on the next two lines.
2. Write the letter. On **Mailings**, choose **Select Recipients › Use an
   Existing List** and select the file.
3. After the greeting, choose **Insert Merge Field** and pick `Name`. Use
   **Preview Results** to check the greeting for each recipient.
4. Choose **Finish & Merge › Edit Individual Documents…** and select the
   records. WordCraft opens the results in a new
   document. Save it separately so you can reuse the letter with its fields.

## Print or export a PDF

Open **File › Print** to check the preview and page range. Use **Save these
pages as PDF…** to keep just those pages. For a copy of the document in
another format, open **File › Export** and choose **PDF document (*.pdf)**.
Open the saved PDF and check the page count, pictures and review marks
before sharing it.

## Keyboard shortcuts

These common defaults apply while editing document text. Use Command for
`Mod` on macOS and Ctrl on Windows and Linux. A desktop environment or
browser can intercept a combination before WordCraft receives it.

| Task | Default keys |
| --- | --- |
| Open, save, print | Mod+O, Mod+S, Mod+P |
| Select all | Mod+A |
| Cut, copy, paste | Mod+X, Mod+C, Mod+V |
| Paste text only | Mod+Shift+Alt+V |
| Undo, redo | Mod+Z, Mod+Shift+Z |
| Find | Mod+F |
| Bold, italic | Mod+B, Mod+I |
| Apply Heading 1 | Mod+Alt+1 |
| New comment | Mod+Alt+M |
| Toggle tracking | Mod+Shift+E |
| New paragraph, line break, page break | Enter, Shift+Enter, Mod+Enter |

**Focus matters.** Mod+Enter inserts a page break in document text and
commits an edit in a Comments pane field. Tab moves between table cells,
can demote a list item at its start and moves focus between dialog controls.

**View or change a binding.** Open **File › Options › Advanced**. Under
**Customize**, open **Keyboard shortcuts**. Choose a category and command
to see its keys. Record a new shortcut, check which command already uses
it and choose **Assign**. To clear a binding, select it and choose **Remove**.
Changes apply immediately.

**List the engine defaults.** With the matching WordCraft CLI installed,
run `wordcraft-cli commands` for command IDs, labels, shortcuts and locations.
To show only entries with keys, use the JSON output with `jq`.

```sh
wordcraft-cli commands --json | jq -r '.[] | select(.shortcut != "") | [.location,.label,.shortcut,.id] | @tsv'
```

A slash separates alternate bindings. This inventory covers the engine
registry. It omits personal changes, window-only commands and keys handled
inside tools and dialogs.

## Settings and further help

Open **File › Options** to change your preferences. For proofing setup,
see [Spelling dictionaries](../spelling-dictionaries.md). For details about
the interface, see [UI behavior](../ui-parity.md).

This first edition still needs a complete list of contextual keys, a
walkthrough of web-specific controls and translated editions.
