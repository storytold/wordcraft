# SigmaWriter rebranding

## Checklist

- [x] Apply the OpenW4 icon and name to the stable desktop window and Windows executable resources.
- [x] Update the stable About dialog and README while preserving upstream credits.
- [x] Record the source and license of the imported assets in `ATTRIBUTION.md`.
- [ ] Verify the branded build and About dialog on Windows and Linux.

## Log

- First branding pass: imported the OpenW4 assets unchanged. Kept the Cargo package names, executable filename, profile paths, installer, update feed, and upstream Nightly identity unchanged.
- Verified all four imported files against the originals by SHA-256 and checked their attribution. Five focused Rust tests cover the window name and the Windows resource path.

## Backlog

- Give SigmaWriter its own profile, OS registration, and update feed before distribution.
- Bring the web entry point and platform installers under the SigmaWriter identity.
- Replace the upstream screenshots with verified SigmaWriter captures.
