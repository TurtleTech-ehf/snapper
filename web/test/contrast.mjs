// Contrast and keyboard checks that run inside a page. No dependencies, so the
// site and the web app can share them.

/** Text below 4.5 to 1 and controls below 3 to 1. */
export function lowContrast() {
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 1;
  const context = canvas.getContext("2d", { willReadFrequently: true });
  const known = new Map();
  const parse = (color) => {
    if (!known.has(color)) {
      context.clearRect(0, 0, 1, 1);
      context.fillStyle = "#000";
      context.fillStyle = color;
      context.fillRect(0, 0, 1, 1);
      const [r, g, b, a] = context.getImageData(0, 0, 1, 1).data;
      known.set(color, [r, g, b, a / 255]);
    }
    return known.get(color);
  };
  const over = ([r, g, b, a], [R, G, B]) => [r * a + R * (1 - a), g * a + G * (1 - a), b * a + B * (1 - a), 1];
  const luminance = ([r, g, b]) => {
    const [x, y, z] = [r, g, b].map((v) => {
      v /= 255;
      return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * x + 0.7152 * y + 0.0722 * z;
  };
  const ratio = (a, b) => {
    const [high, low] = [luminance(a), luminance(b)].sort((x, y) => y - x);
    return (high + 0.05) / (low + 0.05);
  };
  const fade = (element) => {
    let value = 1;
    for (let el = element; el; el = el.parentElement) value *= Number(getComputedStyle(el).opacity);
    return value;
  };
  /** Every color that can be behind an element. A gradient has several. */
  const behind = (element) => {
    const layers = [];
    for (let el = element; el; el = el.parentElement) {
      const style = getComputedStyle(el);
      const stops = style.backgroundImage.match(/(?:rgba?|color)\([^)]*\)/g);
      layers.push(stops ? stops.map(parse) : [parse(style.backgroundColor)]);
      if (layers.at(-1).every((color) => color[3] === 1)) break;
    }
    let results = [parse(getComputedStyle(document.documentElement).colorScheme.includes("dark") ? "#121212" : "#fff")];
    for (const layer of layers.reverse()) results = layer.flatMap((color) => results.map((base) => over(color, base)));
    return results;
  };
  const worst = (color, bases, alpha = 1) =>
    Math.min(...bases.map((base) => ratio(over([color[0], color[1], color[2], color[3] * alpha], base), base)));
  const visible = (el) => {
    const box = el.getBoundingClientRect();
    return box.width > 2 && box.height > 2 && el.checkVisibility({ visibilityProperty: true });
  };
  const name = (el) => {
    const text = (el.innerText || el.placeholder || el.id || "").trim().replace(/\s+/g, " ").slice(0, 40);
    return `${el.tagName.toLowerCase()}${el.className && typeof el.className === "string" ? "." + el.className.trim().split(/\s+/).join(".") : ""} "${text}"`;
  };
  const found = new Set();
  for (const el of document.querySelectorAll("body *")) {
    if (el.closest("svg, script, style, noscript") || !visible(el)) continue;
    if (el.matches(":disabled, :disabled *, [aria-disabled=true], [aria-hidden=true], [aria-hidden=true] *")) continue;
    const style = getComputedStyle(el);
    const words = [...el.childNodes].some((node) => node.nodeType === 3 && /[\p{L}\p{N}]/u.test(node.data)) || (el.value && el.matches("input:not([type=checkbox]), textarea, select"));
    if (words) {
      const value = worst(parse(style.color), behind(el), fade(el));
      if (value < 4.5) found.add(`text ${value.toFixed(2)} ${name(el)}`);
    }
    if (el.placeholder && !el.value) {
      const hint = getComputedStyle(el, "::placeholder");
      const value = worst(parse(hint.color), behind(el), fade(el) * Number(hint.opacity));
      if (value < 4.5) found.add(`placeholder ${value.toFixed(2)} ${name(el)}`);
    }
    // A control is recognized by its edge or by its surface.
    if (el.matches("button, input:not([type=checkbox], [type=file]), select, textarea, .control")) {
      const around = behind(el.parentElement);
      const edge = ["Top", "Right", "Bottom", "Left"]
        .filter((side) => parseFloat(style[`border${side}Width`]) > 0 && style[`border${side}Style`] !== "none")
        .map((side) => parse(style[`border${side}Color`]))
        .filter((color) => color[3] > 0);
      const marks = [...edge, parse(style.backgroundColor)].filter((color) => color[3] > 0);
      const value = Math.max(0, ...marks.map((color) => worst(color, around, fade(el))));
      // Text without an edge or a surface is held to the text rule above.
      // A line on one side divides controls and is not an edge.
      if (edge.length === 4 && value < 3) found.add(`control ${value.toFixed(2)} ${name(el)}`);
    }
  }
  return [...found];
}

/** Presses Tab through the page. Returns each stop and the contrast of its focus ring. */
export async function tabStops(page, limit = 400) {
  await page.evaluate(() => {
    // A click leaves its mark on where Tab starts. Begin at the top again.
    document.body.tabIndex = -1;
    document.body.focus();
    document.body.removeAttribute("tabindex");
    window.scrollTo(0, 0);
  });
  const stops = [];
  const first = [];
  for (let i = 0; i < limit; i++) {
    await page.keyboard.press("Tab");
    const stop = await page.evaluate(() => {
      const el = document.activeElement;
      if (!el || el === document.body || el === document.documentElement) return null;
      window.stopIds ??= new WeakMap();
      const seen = window.stopIds.has(el);
      window.stopIds.set(el, true);
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = 1;
      const context = canvas.getContext("2d");
      const parse = (color) => {
        context.clearRect(0, 0, 1, 1);
        context.fillStyle = color;
        context.fillRect(0, 0, 1, 1);
        const [r, g, b, a] = context.getImageData(0, 0, 1, 1).data;
        return [r, g, b, a / 255];
      };
      const light = ([r, g, b]) => {
        const [x, y, z] = [r, g, b].map((v) => ((v /= 255) <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
        return 0.2126 * x + 0.7152 * y + 0.0722 * z;
      };
      const surface = (start) => {
        for (let at = start; at; at = at.parentElement) {
          const color = parse(getComputedStyle(at).backgroundColor);
          if (color[3] > 0.9) return color;
        }
        return [255, 255, 255, 1];
      };
      // The ring may be on the element or on the box around it.
      let ring = 0;
      for (let at = el, up = 0; at && up < 3; at = at.parentElement, up++) {
        const style = getComputedStyle(at);
        if (style.outlineStyle === "none" || parseFloat(style.outlineWidth) < 1) continue;
        const color = style.outlineStyle === "auto" && style.outlineColor === "auto" ? [0, 95, 204, 1] : parse(style.outlineColor);
        const base = surface(parseFloat(style.outlineOffset) < 0 ? at : at.parentElement);
        const [high, low] = [light(color), light(base)].sort((a, b) => b - a);
        ring = Math.max(ring, (high + 0.05) / (low + 0.05));
      }
      const label = el.getAttribute("aria-label") || el.innerText || el.querySelector?.("img")?.alt || el.id || "";
      return { seen, tag: el.tagName.toLowerCase(), label: label.trim().replace(/\s+/g, " ").slice(0, 50), ring };
    });
    if (!stop) {
      if (stops.length) break;
      first.push(i);
      if (first.length > 3) break;
      continue;
    }
    if (stop.seen) break;
    stops.push(stop);
  }
  await page.evaluate(() => { delete window.stopIds; });
  return stops;
}
