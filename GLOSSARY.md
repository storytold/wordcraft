# WordCraft

A clean-room, Rust-native word processor. These are the words its interface, docs and code use for
the same things.

## Languages and proofing

**Interface language**:
The language of WordCraft's own menus, buttons and messages.
_Avoid_: Display language, UI locale

**Proofing language**:
The language a piece of text is marked as, which decides how its spelling, grammar and hyphenation
are checked. A language is told apart from another by its tag (language, script, region, variant),
never by the name a list shows for it.
_Avoid_: Text language, editing language, document language

**Language pack**:
A downloadable bundle of a language's spelling dictionary and hyphenation patterns.
_Avoid_: Dictionary download, language data (that is the embedded data)

**Language list**:
The proofing languages offered in Set Proofing Language, Review › Language and the status bar's
menu: the languages WordCraft names, plus those of every installed (and, in Set Proofing Language,
every available) Language pack, each once.
_Avoid_: Language menu (that is only one of the places it is shown)

**Your languages**:
The proofing languages Options › Language lists: each English variant in use (the default proofing
language and any in the open document), every language with an installed
Language pack, and every proofing language used in the open document.
_Avoid_: Authoring languages, preferred languages

**Default proofing language**:
The proofing language new blank documents get, set with Set as default; without one, the interface
language.
_Avoid_: Preferred language

**Proofing status**:
Where a language's proofing comes from: built in, an installed Language pack, your own dictionary,
a system dictionary, available to install, or not available.

**Custom dictionary**:
The words you added with Add to Dictionary, accepted in every language.
_Avoid_: User dictionary (in the interface)

**Dictionaries folder**:
A folder of Hunspell dictionaries you supply, used before the system's (an installed Language pack
comes after it).
_Avoid_: Custom dictionaries

## Formatting defaults

**Normal template**
The saved defaults every new blank document starts from: styles, theme fonts and colours, and page setup. Changed with Set As Default ("all new documents"); cleared with Reset.
_Avoid_: default template, global defaults, app defaults

**Template for new documents**
One of the user's own Word templates, chosen in File › Options, that new blank documents are copied from, text and all. WordCraft only reads it. Not the Normal template, which WordCraft writes and which holds formatting only.
_Avoid_: default template

**Document defaults**
One document's own base formatting (the text and paragraph formatting every style in that document builds on). Changing them affects only that document.
_Avoid_: default font (ambiguous: say which of the two is meant)

**Set As Default**
The action that applies formatting to the open document; when "all new documents" is chosen, it also copies that formatting into the Normal template.

## Export

**Strict export**:
An export that writes nothing, and reports why, when a character or picture the output is meant
to show would be missing from it. Text the output doesn't show (hidden text, deletions without
markup) isn't checked.
_Avoid_: Safe mode, validated export

**Missing glyph**:
A character the output draws that no face in the font fallback chain can draw, so it would appear
as an empty box.
_Avoid_: Tofu, box, notdef character

**Missing picture**:
A picture the document refers to that the output cannot include: its part is absent, its data
cannot be decoded, its format is unsupported, or it is linked from outside the file.
_Avoid_: Broken image, dropped image

## Windows

**Document window**:
A top-level window showing one open document. A document can be shown in several document windows
at once (View › New Window); each window shows exactly one.
_Avoid_: Viewport (that is the framework's surface), root window, tab

**Save prompt**:
The question "Save changes?" asked when the last document window showing a document with unsaved
changes is about to close. It belongs to that window and appears there; while it is up, the other
windows wait.
_Avoid_: Close guard, save dialog, unsaved-changes dialog

## Fonts

**Bundled font**:
A font that ships inside WordCraft, so every build and platform has it.
_Avoid_: Built-in font, embedded font (that is a font saved inside a document)

**Installed font**:
A font on the user's own machine, which WordCraft reads but does not ship.
_Avoid_: System font, local font

**Missing font**:
A font a document names that is neither bundled nor installed, so it is drawn with a substitute and flagged.
_Avoid_: Unavailable font, unknown font

**Default font**:
The font new documents created in WordCraft use for body text and headings.
_Avoid_: Normal font, theme font (a document's theme fonts may differ)
