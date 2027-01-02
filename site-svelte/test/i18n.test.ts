import assert from "node:assert/strict";
import { test } from "node:test";
import { I18N } from "../src/lib/i18n.ts";

/**
 * For each translation: the letters that its alphabet adds to the English one,
 * the least share of them in all the texts together, and words that only exist
 * with these letters.
 */
const languages: Record<string, { letters: RegExp; share: number; words: string[] }> = {
  is: { letters: /[áéíóúýþæðö]/giu, share: 0.05, words: ["a", "ad", "i", "med", "thad", "thu", "ur", "vid"] },
  pl: { letters: /[ąćęłńóśźż]/giu, share: 0.02, words: ["dziala", "jezyk", "kazdy", "sa", "sie", "uzyj", "wiecej", "zdan"] },
};

test("every language has every text", () => {
  assert.deepEqual(Object.keys(I18N).sort(), ["en", ...Object.keys(languages)].sort());
  for (const [language, texts] of Object.entries(I18N)) {
    assert.deepEqual(Object.keys(texts).sort(), Object.keys(I18N.en).sort(), language);
    for (const [key, text] of Object.entries(texts)) assert.ok(text.trim(), `${language} ${key} is empty`);
  }
});

for (const [language, { letters, share, words }] of Object.entries(languages)) {
  test(`the ${language} texts are written with the letters of the language`, () => {
    const page = Object.values(I18N[language]).join("\n");
    const own = page.match(letters)?.length ?? 0;
    const all = page.match(/\p{L}/gu)?.length ?? 0;
    assert.ok(own >= share * all, `${own} of ${all} letters`);
  });

  test(`no ${language} word is spelled without its letters`, () => {
    const plain = new RegExp(`(?<![\\p{L}.])(?:${words.join("|")})(?![\\p{L}.])`, "giu");
    for (const [key, text] of Object.entries(I18N[language])) assert.deepEqual(text.match(plain) ?? [], [], `${language} ${key}`);
  });
}
