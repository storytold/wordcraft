# Inter is the default document font

New WordCraft documents use Inter for body text and headings. Bundling the default makes the same family available on desktop and web, including hosts without Aptos. Real Regular, Bold, Italic, and Bold Italic faces support document formatting. Regular, Medium, SemiBold, Bold, Italic, and Bold Italic are unmodified static TTFs from the [Inter 4.1 release](https://github.com/rsms/inter/releases/tag/v4.1), licensed under OFL-1.1.

The faces live in `assets/fonts/` because the optional craft-fonts input and the web subset do not establish availability on every build. The interface font selection is independent.

Documents that name Aptos or Aptos Display keep those names. When the requested font is unavailable, layout tries Inter first and continues to report the original name as missing. Inter is a visual substitute, not a claim of metric compatibility. Saving a document does not embed the bundled faces.

Decision recorded in [WordCraft #10115](https://github.com/storytold/wordcraft/issues/10115).
