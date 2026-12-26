# Corpus manifest — wordcraft-validate

Every entry below was computed from the shipped generator output on
2026-11-06; regenerated 2026-11-07 after the generator learned to list
its separator notes in footnotePr/endnotePr (NOTE-PR-LISTING), and
updated after PR#18 schema/chart/glossary fixes in `gen_stress.py`.
Regenerating with the same seeds reproduces these SHA-256
hashes byte-for-byte.

## Stress corpus (generated, binaries not committed)

Regenerate: `python3 gen_stress.py --all` (writes `corpus/` beside the
script; copy or point the corpus hook at that directory). Validator
verdict for every file: **PASS** (exit 0) — the corpus is valid by
construction, so any Corrupt/Error finding on it is a false positive.

| File | Seed | Size (bytes) | Parts | Axis | SHA-256 |
|---|---|---|---|---|---|
| `monster.docx` | 7 | 2,866,457 | 76 | everything high; altChunk + background on | `70d2ba1aabed321b455b4aa8a2585b155c665bcb9d7fdcb01f424df371f6a253` |
| `axis-revisions.docx` | 8 | 912,376 | 43 | rev-density 0.95, 10 authors, 900 paragraphs | `b48264bbd831b7ac9136803f81fc9b579f3ceaac2d37311af5af31bdb7411baa` |
| `axis-comments.docx` | 9 | 1,019,182 | 43 | 220 threads x depth 8 -> 1,089 comments | `8171c0bbabd58db20348b61418c2a04fc049f72e0ad48c92a533004296ee87d6` |
| `axis-numbering.docx` | 10 | 899,180 | 43 | 300 abstractNum, 60 orphans, 1,200 paragraphs | `3229c2a6395193b856cf53410a56d219896568cc124b6e97257a9a56959d9d9c` |
| `axis-styles.docx` | 11 | 851,202 | 43 | 600 styles, basedOn depth 30 | `d34e2a8157db75d0dba806611f1f4dad4a309d707822a47f6226088e6b15bbaf` |
| `axis-tables.docx` | 12 | 1,331,052 | 43 | 30 tables, 40x8, nesting depth 3 | `63fb1f30d235a7a155fa0bfb71ebee9829470145bccbc6b4f8ead5bcb8465a70` |
| `axis-media.docx` | 13 | 6,473,197 | 89 | 40 media parts, 200 refs, 10 orphans | `79516cc44e39e575ab7917dd1ac338118535e2bb10ee174317b7159e0b451958` |
| `axis-sections.docx` | 14 | 876,031 | 103 | 12 sections (72 header/footer parts) | `f5ef0731cac61ad444e9af91a701d41ffb324fec64bf5439b44790c22bb05cf4` |
| `axis-fields-math.docx` | 15 | 862,499 | 43 | 150 fields, 120 math expressions, 400 bookmarks | `97a63f04a1505854ddcd709d2a93b8ea9d370b4b71ca35ce4a819660b5e6f844` |
| `small-valid.docx` | 16 | 647,750 | 42 | control: everything on, all knobs low | `65f4b058f4282ef4c2ccd5eb7bd9ac76cc88b7382f51d7e3825ccb39810eab14` |

**Resolved gap (2026-11-06):** the first build of this corpus declared
the glossary part with the main document content type in
[Content_Types].xml; Word for the web refused every file carrying it
as corrupt, and the checker missed it. Dissection isolated the cause,
a one-string correction removed the refusal in Word, the generator
was fixed and gained a relationship/content-type pairing audit, the
checker gained the corresponding CT-MISMATCH pairing, and the corpus
was regenerated — the hashes above are the FIXED corpus. Full story
in EVIDENCE.md. The nine non-control files have not yet been
spot-checked in Word; their absence from EVIDENCE.md means exactly
that.

## Calibration fixtures (binaries committed under `calibration/`)

Fixtures `00`–`26` are built by `make_calibration.py` — one defect per
file on a rich valid control (tracked changes, comment, footnote, header,
bookmark pair, custom style, embedded picture). Word for the web outcomes
for fixtures `00`–`26` are recorded in EVIDENCE.md (calibration batches 1
and 2); it records no Word for the web outcome for the later fixtures.

`30-markfinal-2bullets.docx` is not built by `make_calibration.py`, which
builds only `00`–`26`. It is the clean-room synthetic S1 output
(`S1-trigger.docx`, 4,583 bytes, SHA-256
`11335475137fdd6048320d25367644fa2f00501f9f7fd94b060d54b050097ceb`) from
`measurements/8261-markfinal-cleanroom/generate_fixtures.py` in
`reubgr/word-oracles` at revision
`bef68dbf3074e684b7bcb5706447d6edc94f2305` (branch `build/8261-cleanroom`).

| File | Rule | Defect | Size (bytes) | SHA-256 |
|---|---|---|---|---|
| `00-control.docx` | — | valid control (corrected pic construction) | 3342 | `d2b4ded4c8033d37c22c72b5940378d4b9bc03e72ded2df649339ca353f2d8b3` |
| `01-not-zip.docx` | PKG-NOT-ZIP | not a zip archive | 45 | `7040d0be0810f86cd9eac153915469478ebebe4344f2d3fdd5b6ab2c19fe4347` |
| `02-dup-entry.docx` | PKG-DUP-ENTRY | document.xml twice in the archive | 4220 | `f98cc84fa2ae83128d4656bd8b5b13ed750aeca3602ffc1149c59b8962075df9` |
| `03-case-collision.docx` | PKG-CASE-COLLISION | word/Document.xml + word/document.xml | 4220 | `c9da07108ba06206e27918d50efefef895fda566784bbd5c176655ea8e30e212` |
| `04-no-content-types.docx` | PKG-NO-CONTENT-TYPES | [Content_Types].xml missing | 2934 | `06cf9ee0e3acbc445597a46b074fa5215520a004736a63d9b9f796973d2037e6` |
| `05-no-main.docx` | PKG-NO-MAIN | no officeDocument relationship | 3349 | `ac179ca398a26600764f650abae97529f48f088d0d0755c44ef1d23f9521d7de` |
| `06-ct-undeclared.docx` | CT-UNDECLARED | part with undeclared extension | 3451 | `3fb2b19da4fca38605d2a182d3ef22ee1129c37ea0cece15f0a016cb83d447e6` |
| `07-ct-main-type.docx` | CT-MAIN-TYPE | main part typed application/xml | 3341 | `710d438566b31b57c9c2bb319f8c13ccce594bd38472ca9225ecbcb96166358b` |
| `08-xml-malformed-main.docx` | XML-MALFORMED | unclosed tag in document.xml | 3339 | `40f5c51f28da4e8c8873ed92c5712a80d0c3b75f27fd81bd2f6b71401390ba00` |
| `09-xml-malformed-unused.docx` | XML-MALFORMED | malformed word/unused.xml, unreferenced | 3472 | `58e0bc86752ad42691695a25ca9bcd425d19c5cda68cc6a543d0a8b3dcd1bd09` |
| `10-xml-undeclared-prefix.docx` | XML-UNDECLARED-PREFIX | w15 used, never declared | 3354 | `bb0975e28fb1da902db5c379d55e3cc1b06b68890a7570547d79a2a6d9133896` |
| `11-rel-dup-id.docx` | REL-DUP-ID | rId3 twice in document rels | 3339 | `af190f4a444bdb527f1db485ddc803f99c236fe10eb5c4dbf486497e9ddd07a6` |
| `12-rel-dangling.docx` | REL-DANGLING | image relationship -> missing part | 3344 | `6bba0f0fb9739bc2cc166a4683f57ff7ebb49d8ea515dba85896642730c8f8ac` |
| `13-rel-typed.docx` | REL-TYPED | header relationship -> image part | 3337 | `b74899588a509a5786f9f16d73eeaf2de4c754ba424f326d5db334f7a51ac373` |
| `14-comment-dup.docx` | ID-COMMENT-DUP | two w:comment with id 0 | 3366 | `3e3793816b046e182523e5beaa6f930391b4c60f0787d638e1f48f0486a74bbf` |
| `15-comment-ref.docx` | REF-COMMENT | commentReference -> missing comment id 9 | 3343 | `95f6b8ba142d87ee61f071725f20f59aa18af934d45c07df5a67160fc47f2faf` |
| `16-docpr-dup.docx` | ID-DOCPR-DUP | two pictures, same wp:docPr id | 3364 | `efd02f1f4f2766f44c3adb3efbe2e4745eb3f49a5b5fcc8784dcc2c28dd5a797` |
| `17-bookmark-dup.docx` | ID-BOOKMARK-DUP | two bookmarkStart, same id, different names | 3362 | `3d1847ad30c670d55019429f3c7d441de6e6335c28af5e03ec3179472cd7b52b` |
| `18-revision-dup.docx` | ID-REVISION-DUP | two w:ins, same revision id | 3368 | `9effe62ec6252d7a0b15bec76560ad00fb51eb67b257adf2a082927afcba6f04` |
| `19-note-ref.docx` | REF-NOTE | footnoteReference -> missing footnote id 9 | 3342 | `0e0c6bafec3d836780bf16e024c4f3f1b35ecc98d981f71c53f79a814ca16fc9` |
| `20-header-ref.docx` | REF-HEADER | headerReference -> missing rId99 | 3343 | `7f7d82cca596c926e7e7f78acb6aa424ee371f9e018953a5ec9c84dd63f3e3c2` |
| `21-style-ref.docx` | REF-STYLE | pStyle -> undefined style | 3346 | `3b76eeddbae6e4ba7a49e8e758c1443a75e5c1b86404fb24ed22b1e7b9efe5cd` |
| `22-fld-unbalanced.docx` | FLD-UNBALANCED | fldChar begin, no end | 3380 | `bfef44ade4bc236750cddfa405e5083d57416ba422d2d1f45373bb5eb8864b9c` |
| `23-tc-no-p.docx` | STRUCT-TC-NO-P | table cell with no block-level content | 3404 | `d0c08352cd81d9f3a3fa62bae946d4e0e9f2dc94bfbf0dccbfd117cf3df8b560` |
| `24-deltext.docx` | STRUCT-DELTEXT | w:del containing w:t instead of w:delText | 3367 | `464d59b9c05c31b0d341830d847e94ea36dd370eb694615ba32afc08c03242db` |
| `25-move-unpaired.docx` | STRUCT-MOVE-UNPAIRED | moveFromRangeStart, no end | 3370 | `aeef0df53e79067fa8701c52c34ec873d504cef806682257c904398bdabd1450` |
| `26-media-magic.docx` | MEDIA-MAGIC | JPEG bytes in a .png part typed image/png | 3288 | `9c82a9de2e3bc35504e9764e156fd61a574dd706760ddf1ba03228c79a30f165` |
| `27-dml-integer-control.docx` | — | valid DML custom-geometry arcTo integer-radius control | 14042 | `3aaf5649a5b1d01563d8c886159c6bb41c1a38f1306438ceb28bea3dfae43320` |
| `28-dml-fractional.docx` | DML-COORDINATE | fractional wR/hR on a:arcTo in Supported-selected branch | 14047 | `01c785e3b86f9ea7f2a8757cd7df84a5f90af0ad092f65c438a5f71ba6e35d24` |
| `29-dml-fallback-fractional.docx` | DML-COORDINATE | fractional wR/hR on a:arcTo inside mc:Fallback behind Supported mc:Choice | 14087 | `3185c7ce30f8b5f6887bbf8cc162ce016222e47d4ec5d6bbc89b0cc8f17493df` |
| `30-coreprop-timestamp-control.docx` | — | valid core-properties dcterms:created/dcterms:modified canonical UTC control | 1989 | `082d370256a1eb960afc9c1f3f3afdd629087fc62bd15a9c3a532bde9c5be836` |
| `31-coreprop-modified-frac10-z.docx` | COREPROP-TIMESTAMP | dcterms:modified 10-digit fraction with Z (`2026-12-02T15:04:05.1234567890Z`) | 2001 | `1f1b252ef348f720beaa069d46dc9575aeddcd1c12c6665854330e35dc9a9fa2` |
| `32-coreprop-modified-frac4-offset.docx` | COREPROP-TIMESTAMP | dcterms:modified 4-digit fraction with `+02:00` (`2026-12-02T15:04:05.1234+02:00`) | 1999 | `c3528ba8c20d6c62ede8879209bc8b81d056c56f09852565581fb337115500ab` |
| `33-coreprop-modified-frac1-neg1201.docx` | COREPROP-TIMESTAMP | dcterms:modified 1-digit fraction with `-12:01` (`-721` min window edge) | 1992 | `bff2d4a1321812b7c8487f208316f893bbc7a8aee37d2f77154494191e32b2d0` |
| `34-coreprop-modified-frac1-pos1261.docx` | COREPROP-TIMESTAMP | dcterms:modified 1-digit fraction with `+12:61` (`+781` min minute-overflow edge) | 1994 | `1450a64e53f6f975cf9c5a2f100c518635853ab10f2237075834ff8d896267b0` |
| `35-coreprop-modified-lowerz.docx` | COREPROP-TIMESTAMP | dcterms:modified 7-digit fraction with lowercase `z` | 1999 | `fd16e9b4733f9d5b1b61ede34c8893f1a0610b1b36b5c676fe6791767e5d82ef` |
| `36-coreprop-modified-tab-leading.docx` | COREPROP-TIMESTAMP | dcterms:modified with leading literal TAB before canonical UTC | 1992 | `655dfe7ccf42ee54a873863414d4502e28a71e28d395c5f6bbe0464ff0cbba8c` |
| `37-coreprop-created-frac9.docx` | COREPROP-TIMESTAMP | dcterms:created 9-digit fraction with Z (`2026-12-02T15:04:05.123456789Z`) | 2000 | `9c0ff27db86d034d15726b51ab85e137837d929214ae1a02b337d3ad5efd7015` |
| `30-markfinal-2bullets.docx` | NUM-MARK-FINAL-PICTURE-BULLETS | _MarkAsFinal=true + two w:numPicBullet elements (clean-room synthetic) | 4583 | `11335475137fdd6048320d25367644fa2f00501f9f7fd94b060d54b050097ceb` |
