# Wingman

Enable **Show Wingman pane** in File → Options → General, then use the Wingman button in the title bar. Each document window owns its conversation and pending actions.

Use `@document`, `@editor`, or `@selection` in a request. Wingman can read paragraphs and tables, search the body, inspect review comments, select text, apply styles and character formatting, and insert or extend tables. Document edits enter the regular undo history.

For example: “Find the paragraph that mentions shipping delays, make it a Heading 2, and add a comment asking for the source.”

Configure an endpoint using the pane’s configuration button. The app stores `wingman.json` in its own settings directory; a Nightly profile uses its own copy. Use read-only access for inspection, and switch to edit access to change the document. A visual request captures the document page or slide, never the desktop.

Use a one-based word pointer such as `the:34` to inspect an occurrence or insert text immediately before or after it. The body is searched in reading order, including nested table cells; enable `paragraphs` to insert true paragraph breaks. Right-click selected text and open **Wingman rephrase** for synonyms, more precise language, a shorter version, or natural wording. Only requesting a style sends the selection; choosing an alternative applies one undoable edit. **Attach picture…** lets Wingman insert or replace a local image, or use it as a tiled or stretched document background. The Pictures, Arrange, Design, Font and Paragraph sections expose native formatting tools.
