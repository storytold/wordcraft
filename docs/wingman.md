# Wingman in WordCraft

Enable **File → Options → General → Show Wingman pane**, then select **Wingman** on the ribbon. Use `@selection` to ask about selected text.

From this app checkout, run `cargo build --release`. Cargo includes Wingman when `../craft-ai-integrations/integrations/wingman` is present; without it the same command builds the regular app. No feature flag, model server, or prebuilt Wingman binary is required to build.

The companion checkout contains this editor’s tool guide at `integrations/wingman/editors/wordcraft/docs/wingman.md`.
