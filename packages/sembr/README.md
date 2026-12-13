# @turtletech/sembr

Give readers a switch between flowing paragraphs and one sentence per line.
The browser handles the text locally. The reader works without runtime dependencies.

## Use the reader

Install the [Snapper release](https://snapper.turtletech.us/community/#install) with npm.

```sh
npm install https://snapper.turtletech.us/turtletech-sembr-0.1.0.tgz
```

Import the reader once in your browser entry point.

```js
import "@turtletech/sembr";
```

Add the control to your footer.

```html
<button class="sembr-toggle" type="button" aria-pressed="false">
  One sentence per line <span class="sembr-state" aria-hidden="true">off</span>
</button>
```

For plain HTML, load the hosted script in place of the import.

```html
<script defer src="https://snapper.turtletech.us/sembr.js"></script>
```

## Settings

First visits start with line breaks on. Set `data-sembr-default="off"` on
the script or the root HTML element to start with a flowing paragraph.
A reader's saved choice takes precedence. Add `class="no-sembr"` to
a section to leave its layout alone.

For the web app's deterministic formatter, set `data-sembr-engine="wasm"`
on the same element. This loads the formatter from
`https://app.snapper.turtletech.us/` when the switch is on.
If the download or initialization fails, the JavaScript reader handles the page.
See the [setup guide](https://snapper.turtletech.us/docs/howto/web-reader-toggle)
for examples.
