# Wingman command index — WordCraft

[Guide](wingman.md) · [Command index](wingman-commands.md) · [Capability map](wingman-parity.md)

A pointer such as `the:34` is one-based and follows body reading order, including table cells. An attachment names the selected local picture; it does not grant filesystem access. The catalog below names the model-facing functions; the active section and access mode determine which ones are offered on a turn.

## Document

| Tool | Access and arguments |
| --- | --- |
| `document_wordOccurrence` | Read · `pointer:string matchCase?:boolean` |
| `document_readBlocks` | Read · `start?:index limit?:index` |
| `document_searchBody` | Read · `text:text start?:index` |

## Edit

| Tool | Access and arguments |
| --- | --- |
| `text_insertAtWord` | Edit · `pointer:string matchCase?:boolean side:string text:text paragraphs?:boolean` |
| `text_newParagraph` | Edit |
| `text_lineBreak` | Edit |
| `text_pageBreak` | Edit |
| `text_insert` | Edit · `text:text paragraphs?:boolean` |
| `edit_replaceAll` | Edit · `text:text with:text` |

## Review

| Tool | Access and arguments |
| --- | --- |
| `review_wordCount` | Read |
| `review_thesaurus` | Read · `word?:string` |
| `document_comments` | Read · `start?:index` |
| `review_newComment` | Edit · `text:text` |
| `review_reply` | Edit · `id:index text:text` |
| `review_editComment` | Edit · `id:index text:text` |
| `review_resolveComment` | Edit · `id:index value:boolean` |
| `review_deleteComment` | Edit · `id?:index resolved?:boolean all?:boolean` (choose exactly one scope) |

## Pictures

| Tool | Access and arguments |
| --- | --- |
| `picture_useAttachment` | Edit · `use:string width?:number alt?:text fill?:string` |
| `picture_size` | Edit · `width?:number height?:number lockAspect?:boolean scale?:number original?:boolean` |
| `picture_crop` | Edit · `left?:number right?:number top?:number bottom?:number width?:number height?:number` |
| `picture_corrections` | Edit · `brightness?:number contrast?:number sharpen?:number` |
| `picture_color` | Edit · `mode:string saturation?:number` |
| `picture_iconColor` | Edit · `color:string` |
| `picture_effects` | Edit · `effect:string` |
| `picture_removeBackground` | Edit · `tolerance?:index` |
| `picture_compress` | Edit · `maxPixels?:index` |
| `picture_reset` | Edit |
| `picture_style` | Edit · `style:string` |
| `picture_transparency` | Edit · `percent:number` |
| `picture_border` | Edit · `color?:string width?:number` |
| `object_altText` | Edit · `text?:text title?:text decorative?:boolean` |

## Arrange

| Tool | Access and arguments |
| --- | --- |
| `arrange_rotate` | Edit · `direction:string` |
| `arrange_rotation` | Edit · `degrees:number flipH?:boolean flipV?:boolean` |
| `arrange_wrap` | Edit · `wrap:string` |
| `arrange_wrapText` | Edit · `side:string` |
| `arrange_moveWithText` | Edit · `value:boolean` |
| `arrange_position` | Edit · `preset?:string x?:number y?:number` |
| `arrange_bounds` | Edit · `width?:number height?:number x?:number y?:number page?:index to?:object` |
| `arrange_nudge` | Edit · `dx?:number dy?:number` |
| `arrange_align` | Edit · `value:string` |
| `arrange_bringForward` | Edit |
| `arrange_sendBackward` | Edit |
| `arrange_group` | Edit |
| `arrange_ungroup` | Edit |
| `arrange_copyTo` | Edit · `x:number y:number page?:index` |
| `arrange_selectionPane` | Read |
| `select_addObject` | Edit · `index?:index pos?:object` |
| `select_objects` | Edit · `index?:index` |

## Design

| Tool | Access and arguments |
| --- | --- |
| `design_theme` | Edit · `name:string` |
| `design_pageColor` | Edit · `color:string` |
| `design_themes` | Read |

## Font

| Tool | Access and arguments |
| --- | --- |
| `format_underline` | Edit · `value?:boolean` |
| `format_doubleUnderline` | Edit · `value?:boolean` |
| `format_wordUnderline` | Edit · `value?:boolean` |
| `format_strikethrough` | Edit · `value?:boolean` |
| `format_doubleStrikethrough` | Edit · `value?:boolean` |
| `format_subscript` | Edit · `value?:boolean` |
| `format_superscript` | Edit · `value?:boolean` |
| `format_allCaps` | Edit · `value?:boolean` |
| `format_smallCaps` | Edit · `value?:boolean` |
| `format_hidden` | Edit · `value?:boolean` |
| `format_outline` | Edit · `value?:boolean` |
| `format_shadow` | Edit · `value?:boolean` |
| `format_emboss` | Edit · `value?:boolean` |
| `format_engrave` | Edit · `value?:boolean` |
| `format_growFont` | Edit |
| `format_shrinkFont` | Edit |
| `format_clear` | Edit |
| `format_resetChar` | Edit |
| `format_state` | Read |
| `format_bold` | Edit · `value?:boolean` |
| `format_italic` | Edit · `value?:boolean` |
| `format_font` | Edit · `name:string` |
| `format_size` | Edit · `size:number` |
| `format_color` | Edit · `color:string` |

## Paragraph

| Tool | Access and arguments |
| --- | --- |
| `para_alignLeft` | Edit |
| `para_alignCenter` | Edit |
| `para_alignRight` | Edit |
| `para_justify` | Edit |
| `para_indent` | Edit |
| `para_outdent` | Edit |
| `para_single` | Edit |
| `para_double` | Edit |
| `para_oneAndHalf` | Edit |
| `para_normal` | Edit |
| `para_heading1` | Edit |
| `para_heading2` | Edit |
| `para_heading3` | Edit |
| `para_moveUp` | Edit |
| `para_moveDown` | Edit |
| `styles_list` | Read |
| `styles_apply` | Edit · `style:string` |
| `para_style` | Edit · `style:string` |
| `para_align` | Edit · `value:string` |
| `para_bullets` | Edit · `off?:boolean` |
| `para_numbering` | Edit · `off?:boolean` |

## Tables

| Tool | Access and arguments |
| --- | --- |
| `table_distributeColumns` | Edit |
| `table_distributeRows` | Edit |
| `table_insertRowAbove` | Edit |
| `table_insertColumnLeft` | Edit |
| `table_deleteRow` | Edit |
| `table_deleteColumn` | Edit |
| `table_splitTable` | Edit |
| `table_selectTable` | Edit |
| `table_selectCell` | Edit |
| `table_selectColumn` | Edit |
| `table_selectRow` | Edit |
| `insert_table` | Edit · `rows:index cols:index` |
| `table_insertRowBelow` | Edit |
| `table_insertColumnRight` | Edit |

## Navigation

| Tool | Access and arguments |
| --- | --- |
| `edit_find` | Edit · `text:text` |
| `select_range` | Edit · `anchor:object focus:object` |
