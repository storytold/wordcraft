# Test fixtures

- `encrypted-standard-libreoffice.docx` (8,192 bytes): a real password-protected .docx, a compound
  file holding `EncryptionInfo` and `EncryptedPackage`. Produced by LibreOffice 26.8.3.1
  (headless, UNO `storeToURL` with filter `MS Word 2007 XML` and the `Password` property) from a
  one-line plain-text document. Encryption: ECMA-376 "Standard" (EncryptionInfo version 3.2,
  AES-128). Password: `wordcraft`. No personal data; own work, no third-party content.
