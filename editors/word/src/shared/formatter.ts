import { SnapperFormatter, Format, type FormatOptions } from "@snapper/wasm";
import {
  beginFormatTurn,
  endFormatTurn,
  shouldFormatParagraph,
  shouldReplaceText,
  type FormatTurn,
  type RichCounts,
} from "./plain";

let formatter: SnapperFormatter | null = null;
const formatTurn: FormatTurn = { busy: false };

export async function initFormatter(): Promise<void> {
  formatter = new SnapperFormatter();
  await formatter.init();
}

function defaultOptions(): FormatOptions {
  return { format: Format.Plaintext, maxWidth: 0, lang: "en" };
}

async function withFormatTurn(body: () => Promise<void>): Promise<void> {
  if (!beginFormatTurn(formatTurn)) {
    return;
  }
  try {
    await body();
  } finally {
    endFormatTurn(formatTurn);
  }
}

function richCounts(
  pictures: { items: unknown[] },
  hyperlinks: { items: unknown[] },
  fields: { items: unknown[] },
): RichCounts {
  return {
    pictures: pictures.items.length,
    hyperlinks: hyperlinks.items.length,
    fields: fields.items.length,
  };
}

/** Format the entire document body paragraph by paragraph. */
export async function formatDocument(options?: FormatOptions): Promise<void> {
  if (!formatter) return;
  const opts = options ?? defaultOptions();
  await withFormatTurn(() =>
    Word.run(async (context) => {
      const paragraphs = context.document.body.paragraphs;
      paragraphs.load("text");
      await context.sync();

      const rows = paragraphs.items.map((para) => {
        const range = para.getRange();
        const pictures = range.inlinePictures;
        const hyperlinks = range.hyperlinks;
        const fields = range.fields;
        pictures.load("items");
        hyperlinks.load("items");
        fields.load("items");
        return { para, pictures, hyperlinks, fields };
      });
      await context.sync();

      for (const row of rows) {
        const original = row.para.text;
        if (!shouldFormatParagraph(original, richCounts(row.pictures, row.hyperlinks, row.fields))) {
          continue;
        }
        const formatted = formatter!.formatText(original, opts);
        row.para.load("text");
        await context.sync();
        if (!shouldReplaceText(original, row.para.text, formatted)) {
          continue;
        }
        row.para.insertText(formatted, Word.InsertLocation.replace);
        await context.sync();
      }
    }),
  );
}

/** Format the current selection. */
export async function formatSelection(options?: FormatOptions): Promise<void> {
  if (!formatter) return;
  const opts = options ?? defaultOptions();
  await withFormatTurn(() =>
    Word.run(async (context) => {
      const selection = context.document.getSelection();
      selection.load("text");
      const pictures = selection.inlinePictures;
      const hyperlinks = selection.hyperlinks;
      const fields = selection.fields;
      pictures.load("items");
      hyperlinks.load("items");
      fields.load("items");
      await context.sync();

      const original = selection.text;
      if (!shouldFormatParagraph(original, richCounts(pictures, hyperlinks, fields))) {
        return;
      }
      const formatted = formatter!.formatText(original, opts);
      selection.load("text");
      await context.sync();
      if (!shouldReplaceText(original, selection.text, formatted)) {
        return;
      }
      selection.insertText(formatted, Word.InsertLocation.replace);
      await context.sync();
    }),
  );
}
