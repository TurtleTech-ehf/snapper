import assert from "node:assert/strict";
import test from "node:test";
import {
  beginFormatTurn,
  endFormatTurn,
  isRichContent,
  replacementIndexes,
  shouldFormatParagraph,
  shouldReplaceText,
  type FormatTurn,
  type ParagraphSnapshot,
} from "../src/shared/plain";

const plain: ParagraphSnapshot = {
  text: "Hello world. This is a test.",
  pictures: 0,
  hyperlinks: 0,
  fields: 0,
};

function formatSentences(text: string): string {
  return text.replace(". ", ".\n");
}

test("rich paragraphs and selections are not rewritten", () => {
  assert.equal(isRichContent({ pictures: 1, hyperlinks: 0, fields: 0 }), true);
  assert.equal(isRichContent({ pictures: 0, hyperlinks: 1, fields: 0 }), true);
  assert.equal(isRichContent({ pictures: 0, hyperlinks: 0, fields: 2 }), true);
  assert.equal(isRichContent({ pictures: 0, hyperlinks: 0, fields: 0 }), false);
  assert.equal(shouldFormatParagraph("   ", plain), false);
  assert.equal(shouldFormatParagraph(plain.text, { ...plain, pictures: 1 }), false);
  assert.equal(
    shouldFormatParagraph(plain.text, { ...plain, hyperlinks: 1 }),
    false,
  );
  assert.equal(shouldFormatParagraph(plain.text, { ...plain, fields: 1 }), false);
});

test("a stale live snapshot is not written", () => {
  const formatted = formatSentences(plain.text);
  assert.equal(shouldReplaceText(plain.text, plain.text, formatted), true);
  assert.equal(shouldReplaceText(plain.text, "typed since", formatted), false);
  assert.equal(shouldReplaceText(plain.text, plain.text, plain.text), false);
  const indexes = replacementIndexes(
    [
      plain,
      { ...plain, text: "Has a picture.", pictures: 1 },
      { ...plain, text: "See https://example.test.", hyperlinks: 1 },
      { ...plain, text: "A field.", fields: 1 },
      { ...plain, text: "   " },
      { ...plain, text: "Already.\nBroken." },
    ],
    formatSentences,
    (index) => (index === 0 ? "user typed over the first paragraph" : plain.text),
  );
  assert.deepEqual(indexes, []);
});

test("only a still-current plain paragraph is replaced", () => {
  const second: ParagraphSnapshot = {
    text: "Second sentence. Third sentence.",
    pictures: 0,
    hyperlinks: 0,
    fields: 0,
  };
  const indexes = replacementIndexes(
    [plain, { ...plain, pictures: 1 }, second],
    formatSentences,
    (index) => [plain.text, plain.text, second.text][index],
  );
  assert.deepEqual(indexes, [0, 2]);
});

test("a second format turn waits until the first releases", async () => {
  const turn: FormatTurn = { busy: false };
  let release: () => void = () => {};
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  assert.equal(beginFormatTurn(turn), true);
  const first = (async () => {
    try {
      await gate;
      return "ran";
    } finally {
      endFormatTurn(turn);
    }
  })();
  assert.equal(beginFormatTurn(turn), false);
  assert.equal(turn.busy, true);
  release();
  assert.equal(await first, "ran");
  assert.equal(turn.busy, false);
  assert.equal(beginFormatTurn(turn), true);
  endFormatTurn(turn);
  assert.equal(turn.busy, false);
});
