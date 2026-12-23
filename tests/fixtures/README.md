# Fixtures

- `NotoSans-Regular.ttf` — Noto Sans, SIL Open Font License 1.1. Source: https://github.com/notofonts/latin-greek-cyrillic
- `layout/*.html` — layout and pagination cases, run by `layout_fixtures` in `src/lib.rs`.
  Each file states its expectation in words in `<meta name="description">` and for the test
  in `<meta name="pages" content="N">` (page count), `<meta name="page-N" content="...">`
  (text page N starts with), `<meta name="x" content="Word 130">` (where a run starts) and
  `<meta name="row" content="A B">` (runs on one line). All use a 260×160pt content area with
  20pt lines, eight lines to a page, so the arithmetic in the descriptions can be checked by
  hand.
- `templates/*.html` — an invoice and a report built the way browser templates are (flex
  header, grid cards, a sidebar layout over several pages); `renders_templates` checks they render.
