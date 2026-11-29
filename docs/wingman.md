# Wingman

Enable **Show Wingman pane** in File → Options → General, then use the Wingman button in the title bar. Each document window owns its conversation and pending actions.

Use `@document`, `@editor`, or `@selection` in a request. Wingman can read paragraphs and tables, search the body, inspect review comments, select text, apply styles and character formatting, and insert or extend tables. Document edits enter the regular undo history.

For example: “Find the paragraph that mentions shipping delays, make it a Heading 2, and add a comment asking for the source.”

Configure an endpoint using the pane’s configuration button. The app stores `wingman.json` in its own settings directory; a Nightly profile uses its own copy. Use read-only access for inspection, and switch to edit access to change the document. A visual request captures the document page or slide, never the desktop.

