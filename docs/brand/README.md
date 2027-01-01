# The PS-3300 Workstation logo

Three piano keys that hum, sing and talk, one for each panel: LEFT, CENTER and RIGHT. The black keys are the gaps between them.
The name is always "PS-3300 Workstation". "A voice under every key." is a line to put under it, not a second name.

## Files

| File | Use it for |
| :--- | :--- |
| [mark.svg](mark.svg) | The keys alone on a dark page, from 26 pixels up, the height at which the app's toolbar draws them. On a light page use the tile |
| [mark-small.svg](mark-small.svg) | Below 26 pixels, such as a browser tab. It keeps the mouths and drops the eyes |
| [tile.svg](tile.svg) | Square avatars and the app icon, from 32 pixels up. A round crop cuts the top corners of the outer keys |
| [tile-512.png](tile-512.png), [tile-1024.png](tile-1024.png) | The tile, for places that do not take SVG |
| [lockup-light.svg](lockup-light.svg) | Keys on their dark tile, and the name, on a light page, from 120 pixels wide |
| [lockup-dark.svg](lockup-dark.svg) | Keys and name on a dark page, from 120 pixels wide |
| [social.png](social.png) | The card shown with a shared link, 1280 by 640. Drawn from [social.svg](social.svg) |
| [PS-3300-Workstation.icns](../../assets/PS-3300-Workstation.icns) | The macOS icon. It holds the tile, and at 16 pixels [icon-16.svg](icon-16.svg), which has no eyes |

To show the right lockup on light and dark pages, from the top folder of the repository:

```html
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/lockup-dark.svg">
  <img alt="PS-3300 Workstation" src="docs/brand/lockup-light.svg" width="480">
</picture>
```

## Colours

The logo uses the colours of the app's window and no others. Each is a constant in [widgets.rs](../../crates/ps3300-app/src/widgets.rs). If a constant changes there, change the logo too.

| Name | Constant | Hex | Where |
| :--- | :--- | :--- | :--- |
| Orange | `KORG_ORANGE` | `#DA6026` | The humming key and the dot on the i |
| Amber | `LED_AMBER` | `#F0AA28` | The singing key, and the Korg PS-3300 FS line on the card |
| Cyan | `VFD_CYAN` | `#6EECD6` | The talking key, and the patch cord on the card |
| Ground | `APP_BG` | `#0E0E10` | Faces, the tile, the ground of the card, letters on light pages |
| Silkscreen | `SILKSCREEN` | `#E0DBCD` | Letters on dark pages and on the card, and the tip of the plug on the card |

Against white, amber has a contrast of 2.0 to 1 and cyan 1.4 to 1. That is too weak, so on light pages the keys stand on the dark tile. On the tile the weakest key, orange, has 5.2 to 1.

## Space

Leave the width of one key clear on every side of the mark and the lockup. The tile has its own margin and needs no more.

## Please do not

- change the colours, the faces or the order of the keys
- stretch, tilt or outline the mark, or add a shadow
- put the bare mark on a white, pale, orange, amber or cyan ground: use the tile there
- add the patch cord to the mark, the tile or the lockup: it belongs to the card
- set the name in another typeface and call it the logo, or redraw it to look like Korg's lettering
- put the logo beside Korg's name or logo in a way that suggests Korg made or endorsed this project

## Use

The name and logo identify this project. Use them to point at it, not for a changed version in a way that suggests it is the original.
