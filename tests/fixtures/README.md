# Fixtures

- `NotoSans-Regular.ttf` — Noto Sans, SIL Open Font License 1.1. Source: https://github.com/notofonts/latin-greek-cyrillic
- `paged/*.html` — pagination cases, run by `paged_fixtures` in `src/lib.rs`. Each file states
  its expectation in words in `<meta name="description">` and for the test in
  `<meta name="pages" content="N">` (page count) and `<meta name="page-N" content="...">`
  (text page N starts with). All use a 260×160pt content area with 20pt lines, eight lines
  to a page, so the arithmetic in the descriptions can be checked by hand.
