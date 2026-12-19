# Thai paragraph alignment

Status: 2026-11-06. This change adds a stored Thai Distributed alignment value,
command/UI support and distinct DOCX round trips. HTML, RTF and ODT export it as Justify.
Wrapped Thai Distributed lines share extra width across spaces and eligible Thai
cluster boundaries, using the smaller adjacent font size. Space expansion is capped at 0.5em,
ordinary Thai cluster gaps at 0.15em, and eligible preposed-vowel-to-consonant gaps at 0.08em.
A preposed vowel can take spacing without becoming a wrap opportunity: it stays with its consonant
on narrow Thai Distributed lines. Combining marks and shaped clusters remain intact.
Final and explicit-break lines retain natural spacing. Ordinary Justify retains its existing spacing and manual-break
behavior. Drawing, caret, selection and PDF use the same geometry. The caps and the automatic
command and dialog choices have not been compared with Word.

This branch retains the base wrapping algorithm. Dictionary segmentation and safe emergency
wrapping are reviewed independently in PR #1713. No ICU dependency is added here.
