# Traditional Chinese (zh-hant) wording for the font substitution notices

`tl!` looks strings up in storytold/craft-i18n, embedded from `CRAFT_I18N_DIR` at the commit in
`craft-i18n.rev` (see [../localization.md](../localization.md)). The pinned commit lacks these rows,
so SXPDF carries them in its in-repository overlay, `crates/ui-egui/i18n/zh-hant/pdfcraft.tsv`, which
`crates/ui-egui/build.rs` merges into the embedded zh-hant catalog (spec `cjk-font-fallback.md`
§2.9, milestone M7). `i18n::tests::traditional_chinese_has_the_font_notices_and_the_chrome` checks
that each is still looked up and translated. Once craft-i18n has them, the overlay rows can go.

The wording follows §2.9 of the spec. Placeholders are kept as in the English key; a trailing `…`
is kept.

## Rows (`context<TAB>English<TAB>translation`)

```tsv
	“{font}” lacks {n} characters ({chars}); they are shown in “{fallback}”.	「{font}」缺少 {n} 個字（{chars}），已改用「{fallback}」顯示。
	The licence of “{font}” doesn't allow embedding it in a PDF; “{fallback}” is used instead.	「{font}」的授權不允許內嵌到 PDF，已改用「{fallback}」。
	“{font}” may only be embedded whole; “{fallback}” is used instead.	「{font}」不允許部分內嵌，已改用「{fallback}」。
	“{font}” isn't installed on this computer; new text uses “{fallback}”.	這台電腦沒有安裝「{font}」，新輸入的字改用「{fallback}」。
	“{font}” can't be embedded in a PDF; “{fallback}” is used instead.	「{font}」無法內嵌到 PDF，已改用「{fallback}」。
	No font on this computer can draw “{c}” ({code}). Choose a font that has it (Load font… or Installed fonts…).	這台電腦上沒有字型可以顯示「{c}」（{code}）。請選擇含有此字的字型（載入字型…或已安裝的字型…）。
	Font substitutions: {n}	字型替換：{n}
	{n} characters in this document use a substitute font. Select to review them before printing.	此文件有 {n} 個字使用替代字型，列印前可點此查看。
	Page {page}: “{font}” → “{fallback}”: {chars} ({count})	第 {page} 頁：「{font}」→「{fallback}」：{chars}（{count}）
	Missing characters	字型缺字
	Licence doesn't allow embedding	授權不允許內嵌
	Partial embedding not allowed	不允許部分內嵌
	Bitmap-only font	點陣字型
	Variable font	可變字型
	Font not installed	未安裝此字型
	Font file too large	字型檔過大
	Substitute for “{font}” ({why})	「{font}」的替代字型（{why}）
	{n} characters use a substitute font.	有 {n} 個字使用替代字型。
	Review…	查看…
	List the characters that use a substitute font	列出使用替代字型的字
	Font substitutions	字型替換
	No text in this document uses a substitute font.	此文件沒有使用替代字型的文字。
	These characters are drawn with another font than the one chosen for them, because that font lacks them or may not be embedded.	這些字因原字型缺字或不允許內嵌，改用其他字型顯示。
@id	view.font_substitutions	字型替換…
```

The list row's `{count}` is the plural string `{n} character` / `{n} characters`
(`crate::i18n::trn`). Chinese has one CLDR plural form, so its `@plural` row has the single form
`共 {n} 字`, which makes the row read as the spec words it:
`第 {page} 頁：「{font}」→「{fallback}」：{chars}（共 {n} 字）`.

## Where each string is used

| English key | Where |
|---|---|
| The four “… is used instead” / “lacks {n} characters” sentences | Toast after typing in a font the user picked (`content_ui::substitution_message`) |
| “No font on this computer can draw …” | Edit text refusal of a character no face draws (`content_ui::no_font_message`, wording from `pdfcraft_edit::text::NO_FONT_FOR`) |
| “Font substitutions: {n}” and its tooltip | Badge in the mode bar (`font_notices::badge_label`, `badge_tooltip`) |
| “Page {page}: …”, the reasons, “Font substitutions”, the caption and the empty state | View ▸ Font substitutions… list (`dialogs/font_substitutions_ui.rs`) |
| “Substitute for “{font}” ({why})” | Properties ▸ Fonts (`dialogs/properties.rs::fallback_note`) |
| “{n} characters use a substitute font.”, “Review…” and its tooltip | Print dialog (`workflows/print_ui/body.rs`) |

“Load font…” and “Installed fonts…” in the refusal name the Add text font menu's entries; if the
zh-hant catalog words those entries differently, use its wording there.
