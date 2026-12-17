# WordCraft desktop privacy policy

This policy describes the WordCraft desktop app distributed by Learning Machines LLC, including the Windows package installed through WinGet. It does not cover the ArtCraft website, Launcher, or separate apps and services you choose to use with WordCraft.

## What WordCraft keeps on your device

WordCraft processes documents locally. To restore your workspace and settings between sessions, it keeps recent document paths, preferences, and the author name and initials you enter. Your custom dictionary is also saved locally. WordCraft can keep document recovery copies to help you recover unsaved changes after an interruption, and it keeps rotating desktop diagnostic logs locally. If you add a font through the app, it can keep a local copy of that font.

The Windows settings folder is normally `%APPDATA%\WordCraft`. On macOS, it is normally `~/Library/Application Support/WordCraft`. On Linux and FreeBSD, it is normally `$XDG_CONFIG_HOME/wordcraft` or `~/.config/wordcraft`. A custom profile or sandbox can change the location.

## Retention and deletion

Preferences, recent paths, and dictionary entries persist between sessions. Quit WordCraft before changing its settings files, and back up anything you want to keep, particularly unrecovered work.

- **Preferences and recent paths:** Remove `ui.json` on older releases such as 0.13.2. On newer releases, remove both `config.toml` and any legacy `ui.json` so that old preferences cannot be imported again.
- **Custom dictionary:** Removing `custom-dictionary.txt` alone is not enough. The preferences file can also contain a copy of the words. Remove the words from the dictionary file and from any saved preferences copies. To clear the entire default dictionary and reset your settings, remove both `custom-dictionary.txt` and the preferences files described above. If you selected a separate dictionary file, check it, the default `custom-dictionary.txt`, and your saved preferences for copies of the same words. Resetting WordCraft does not delete a separate file.
- **Logs and recovery:** You can manually remove local files you no longer need from `logs` and `recovery`.

Removing your profile does not delete documents saved elsewhere.

Saved documents can contain author names and other information, for example in comments and tracked changes. Clearing your profile does not remove information already written into a document or copies you have shared.

## Network requests and sharing

On desktop, **Help → Copy System Information** opens a preview only when you
select it. It gathers the app version and build identifier, OS and architecture,
CPU and memory information where supported, and the active graphics adapter and
backend when available. Unavailable fields are shown as Unknown. The preview
does not read documents or logs or include user names, file paths, account
details, or machine identifiers. Selecting **Copy** places the displayed report
on the clipboard. Closing the preview leaves the clipboard unchanged. The
preview does not send the report over the network.

Stable desktop builds with update checks enabled check in the background at startup and from **Help → Check for Updates**. WordCraft 0.13.2 uses GitHub's releases API and may fall back to the public release page and checksum file on GitHub. Newer stable builds check the signed release catalog and its signature on `getartcraft.com` first, and can fall back to GitHub release information.

These HTTPS requests can expose normal connection information, such as your IP address and an app-identifying user-agent, to the server they contact. They do not send document contents, recent file paths, author names or initials, dictionary entries, preferences, or local diagnostic logs. Choosing to download an update also makes a network request. See [GitHub's privacy statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement) for GitHub's handling of requests.

In versions with downloadable language packs, choosing **Add a language…** can enable downloads and fetch the pack list from GitHub. With downloads on, WordCraft can also fetch the list in the background at launch if there is no current cached list, and can download requested language packs and fonts from GitHub. A download request can reveal the requested pack or font to GitHub, including the language of a requested pack. These requests are separate from update checks. Installed packs may live in the shared Craft Fonts store rather than in your WordCraft profile.

WordCraft does not require an account for local editing and does not automatically upload your documents or local diagnostic logs to Learning Machines LLC. If you deliberately share a document or log, open an external link, print to a network printer, or connect a tool or agent to WordCraft, the recipient or service you select can receive the information you send or make available to it. Its handling of that information is separate from WordCraft's.

## Questions

See the [WordCraft project](https://github.com/storytold/wordcraft) for support. Do not include private documents, file paths, or diagnostic logs in a public issue without reviewing and redacting them first.
