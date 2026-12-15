# WordCraft desktop privacy policy

This policy describes the WordCraft desktop app distributed by Learning Machines LLC, including the Windows package installed through WinGet. It does not cover the ArtCraft website, Launcher, or separate apps and services you choose to use with WordCraft.

## What WordCraft keeps on your device

WordCraft processes documents locally. To restore your workspace and settings between sessions, it keeps recent document paths, preferences, and the author name and initials you enter. Your custom dictionary is also saved locally. WordCraft can keep document recovery copies to help you recover unsaved changes after an interruption, and it keeps rotating desktop diagnostic logs locally. If you add a font through the app, it can keep a local copy of that font.

The Windows settings folder is normally `%APPDATA%\WordCraft`. On macOS, it is normally `~/Library/Application Support/WordCraft`. On Linux and FreeBSD, it is normally `$XDG_CONFIG_HOME/wordcraft` or `~/.config/wordcraft`. A custom profile or sandbox can change the location.

## Retention and deletion

Preferences, recent paths, and dictionary entries persist between sessions. To reset or remove them, quit WordCraft and remove the applicable files from the settings folder: `ui.json` for preferences and recents, or `custom-dictionary.txt` for the custom dictionary. You can also remove local `logs` and copies in the `recovery` folder that you no longer need. Back up anything you want to keep first, particularly unrecovered work and any templates or fonts stored in your profile. Removing your profile does not delete documents saved elsewhere.

Saved documents can contain author names and other information, for example in comments and tracked changes. Clearing your profile does not remove information already written into a document or copies you have shared.

## Network requests and sharing

The desktop app checks for updates in the background at startup. You can also check from the Help menu. For the WinGet release, the updater requests public release information from GitHub over HTTPS, with a GitHub Pages release feed as a fallback. The request can expose normal connection information, such as your IP address and an app-identifying user-agent, to GitHub. It does not send document contents, recent file paths, author names or initials, dictionary entries, preferences, or local diagnostic logs. If you choose to download an update, that download also makes a network request. See [GitHub's privacy statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement) for GitHub's handling of requests.

WordCraft does not require an account for local editing and does not automatically upload your documents or local diagnostic logs to Learning Machines LLC. If you deliberately share a document or log, open an external link, print to a network printer, or connect a tool or agent to WordCraft, the recipient or service you select can receive the information you send or make available to it. Its handling of that information is separate from WordCraft's.

## Questions

See the [WordCraft project](https://github.com/storytold/wordcraft) for support. Do not include private documents, file paths, or diagnostic logs in a public issue without reviewing and redacting them first.
