# Wingman capability map — WordCraft

[Guide](wingman.md) · [Command index](wingman-commands.md) · [Capability map](wingman-parity.md)

**Live references:** `@document`, `@editor`, `@selection`, `@attachment`. Type a reference in the composer to include it in the request.

| Editor workflow | What Wingman can do | Relevant tools |
| --- | --- | --- |
| Occurrence editing | Find one occurrence and insert before or after it, with optional paragraph breaks. | `document_wordOccurrence`, `text_insertAtWord` |
| Text and review | Search the document, count words in the selection or document using the Word Count dialog’s scope, or consult the thesaurus. | `edit_find`, `review_wordCount`, `review_thesaurus` |
| Styles and formatting | Inspect the current selection's formatting, list document styles, and apply a style by name or ID in edit mode. | `format_state`, `styles_list`, `styles_apply` |
| Comment threads | Inspect, edit or resolve a comment by ID; delete one thread, resolved threads, or all comments in a single undoable edit. | `document_comments`, `review_editComment`, `review_resolveComment`, `review_deleteComment` |
| Pictures | Crop an existing picture or use the attached picture. | `picture_crop`, `picture_useAttachment` |
| Rephrasing | Right-click a selection, choose a style, then choose an alternative. Only the last step replaces text; normal Undo restores it. | Editor UI |

**Try it:** “Find the 34th occurrence of “the”. Show the paragraph first, then insert the new sentence after that occurrence.”

## Maintaining the contract

From this checkout, run `cargo test --locked -p wordcraft-ui-egui --lib wingman`. The parity fixture compares this editor’s advertised tools with the command index and checks the documented access classifications. Update both when deliberately changing the contract. No provider, credentials, or sibling checkout is needed for the fixture.
