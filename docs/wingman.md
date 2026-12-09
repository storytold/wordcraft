# Wingman in WordCraft

Desktop chats, drafts, earlier threads, context summaries and tool receipts are saved as `<project filename>-wingman.json` beside the project, not inside it. The session loads when Wingman first opens; Save As follows the new project filename. Untitled projects retain chats in this window until saved. Browser builds use **Threads → Session JSON** to export or import chats explicitly. Session files contain private chat text, not credentials, provider configuration, approvals or preview pixels; reopening never runs an action.

New chats leave the native project format unchanged, so stock apps can open and save the project without touching its separate session. Older embedded chats migrate to the session file before their embedded copy is removed; save the project afterward to finish migration.

Initially added in [PR#226](https://github.com/storytold/craft-ai-integrations/pull/226), so long as `../craft-ai-integrations/integrations/wingman/.cargo/editor.toml` exists, the build includes the wingman bridge, similar to how `craft-fonts` works when the adjacent folder is present for craft-related fonts' inclusion in the build, the ai-integrations layer must be cloned adjacently, the build will automatically include this layer thereafter.

From the directory containing this editor, run `git clone --branch feat/wingman https://github.com/CommanderTurtle/craft-ai-integrations.git craft-ai-integrations`. Then run `cargo build --release` inside the editor checkout. Without the integration, the same command builds the regular app.

Adding or removing the sibling checkout changes Cargo's dependency graph. Run that build once without `--locked` before using locked checks or packaging; keep the resulting local lockfile with that build configuration. Stock CI and release jobs remain stock unless their builder supplies the sibling checkout.

Enable **File → Options → General → Show Wingman pane**, then select **Wingman** on the ribbon. Use `@selection` to ask about selected text.

[WordCraft tool guide](https://github.com/CommanderTurtle/craft-ai-integrations/blob/feat/wingman/integrations/wingman/editors/wordcraft/docs/wingman.md)

Plain `cargo build --release` automatically includes Wingman when the adjacent checkout is present. The application’s default-enabled `wingman` feature forwards through its internal dependencies; `--features wingman` selects it explicitly and `--all-features` includes it. `--no-default-features` disables it for the selected application package. Without the adjacent checkout, Cargo reports that Wingman was skipped and builds the stock application. No Wingman implementation is fetched as a substitute; the declared official `craft-ai-agents` permissions dependency and ordinary native dependencies can still require Cargo’s normal Git/registry fetches.
