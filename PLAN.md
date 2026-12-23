# PLAN

## Поддерживаемое подмножество (v1)

- HTML: `html body div p span h1-h6 b strong i em u br hr ul ol li table tr td th img a`
  плюс любые неизвестные теги как inline/block по `display`. Сущности `&amp;` и `&#NNN;`.
- CSS: `<style>` и `style=""`. Селекторы: тег, `.class`, `#id`, потомок, группы через запятую.
  Специфичность и наследование по CSS 2.1.
- Свойства: `display` (block/inline/none/list-item/table*), `margin`, `padding`, `border`
  (сплошная), `width`, `color`, `background-color`, `font-family/size/weight/style`,
  `line-height`, `text-align`, `text-decoration: underline`,
  `page-break-before/after/inside`, `break-*`, `orphans`, `widows`.
- `@page { size; margin }`. Единицы: `px pt mm cm in em %`.

## Зависимости

- `ttf-parser` — cmap, метрики глифов (без зависимостей, no_std).
- `miniz_oxide` — FlateDecode для потоков и шрифтов.
- Всё остальное своё: HTML-токенизатор, CSS, раскладка, PDF-writer.

## Фазы

Все шесть готовы.

1. PDF-writer + шрифт: страница с текстом, Type0 + ToUnicode, копирование/поиск в просмотрщике.
2. HTML → DOM, CSS-каскад, computed style.
3. Блочная раскладка + строки (перенос по пробелам, text-align).
4. Пагинация: разрезание блоков по строкам, page-break-*, orphans/widows, `@page`.
5. Таблицы (повтор `thead` на каждой странице), списки, `img` (JPEG как есть, PNG через deflate).
6. Сабсеттинг шрифтов, бенчмарки (`cargo run --release --example bench -- font.ttf`).

## После v1

- Готово: колонтитулы и номера страниц, `@page { @top-left … @bottom-right { content: … counter(page) counter(pages) } }`.
- Готово: ссылки `<a href>` (внешние и `#id` на блочные элементы) и закладки по `h1`–`h6`.
- Готово: альфа в цветах (ExtGState), рамки `dashed` и `dotted`.
- Готово: селекторы атрибутов, `+` и `~`, структурные псевдоклассы, `:not()`; матчинг без экспоненциального перебора.
- Готово: flex-ряды (перенос, grow/shrink/basis, justify, align, auto-отступы) и grid с явными колонками (`fr`, `minmax`, `repeat(auto-fill)`, `grid-column`); каждая колонка рвётся по страницам сама.

## Кандидаты на v2

- Колонтитулы: `@page :first`/`:left`/`:right`, боковые поля (`@left-middle`), многострочное `content`.
- Атрибуты оформления таблиц: `border`, `cellpadding`, `width`, `bgcolor`, `align`.
- Запасной шрифт для символов, которых нет в выбранном.
- Отложенные упрощения помечены в коде `ponytail:`.

## Вне v1

float, position, JS, внешние ресурсы по сети, двунаправленный текст, лигатуры/шейпинг.
