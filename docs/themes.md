# Themes

`pe` has four themes: `classic` (the default), `dark`, `light` and `high-contrast`.

| | |
|---|---|
| <img src="images/screenshot.svg" alt="classic theme"><br>`classic` | <img src="images/screenshot-dark.svg" alt="dark theme"><br>`dark` |
| <img src="images/screenshot-light.svg" alt="light theme"><br>`light` | <img src="images/screenshot-high-contrast.svg" alt="high-contrast theme"><br>`high-contrast` |

## Choosing a theme

**View > Theme...** lists the themes. Moving through the list applies each one so you can see it. Enter (or Apply) keeps the highlighted theme and saves it to your config file. Esc (or Cancel) goes back to the theme you had.

<img src="images/screenshot-themes.svg" alt="The theme picker">

You can also set it directly:

```toml
theme = "dark"
```

## Changing colors

`[colors]` overrides individual colors on top of the current theme. Values are `"#rrggbb"`, `"#rgb"`, or a terminal color name: `black`, `red`, `green`, `yellow`, `blue`, `magenta`, `cyan`, `gray`, `darkgray`, `lightred`, `lightgreen`, `lightyellow`, `lightblue`, `lightmagenta`, `lightcyan`, `white`.

```toml
[colors]
keyword = "#c678dd"
comment = "#7f848e"
text_bg = "#101010"
```

Interface colors: `text_fg`, `text_bg`, `selection_fg`, `selection_bg`, `gutter_fg`, `menu_fg`, `menu_bg`, `status_fg`, `status_bg`, `explorer_fg`, `explorer_bg`, `current_line_bg`, `ruler_fg`, `ruler_bg`.

Syntax and status colors: `keyword`, `string`, `comment`, `function`, `type`, `number`, `constant`, `property`, `operator`, `punctuation`, `attribute`, `tag`, `escape`, `namespace`, `heading`, `link`, `error`, `warning`, `info`, `added`, `modified`, `deleted`, `untracked`, `ignored`, `conflicted`.

## Terminal colors

When the terminal reports truecolor support (`COLORTERM=truecolor` or `24bit`), themes use their exact colors. Otherwise `pe` picks the closest colors from the 256-color palette, and the result depends on how your terminal defines them. Most modern terminals support truecolor: iTerm2, kitty, WezTerm, Ghostty, Alacritty, GNOME Terminal and Windows Terminal. macOS Terminal.app doesn't.
