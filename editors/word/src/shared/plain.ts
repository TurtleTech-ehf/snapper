/** Counts of non-text content in a Word range. */
export interface RichCounts {
  pictures: number;
  hyperlinks: number;
  fields: number;
}

export interface FormatTurn {
  busy: boolean;
}

/** Pictures, hyperlinks, and fields must not be replaced with plain text. */
export function isRichContent(counts: RichCounts): boolean {
  return counts.pictures > 0 || counts.hyperlinks > 0 || counts.fields > 0;
}

/** Blank paragraphs and rich ranges are left unchanged. */
export function shouldFormatParagraph(text: string, counts: RichCounts): boolean {
  return text.trim() !== "" && !isRichContent(counts);
}

/**
 * Write only when formatting changed the snapshot and the live text is still
 * that snapshot.
 */
export function shouldReplaceText(
  original: string,
  live: string,
  formatted: string,
): boolean {
  return live === original && formatted !== original;
}

/** One format pass at a time. A second caller is refused until release. */
export function beginFormatTurn(turn: FormatTurn): boolean {
  if (turn.busy) {
    return false;
  }
  turn.busy = true;
  return true;
}

export function endFormatTurn(turn: FormatTurn): void {
  turn.busy = false;
}

export interface ParagraphSnapshot extends RichCounts {
  text: string;
}

/** Indexes whose plain snapshot is still current and would change. */
export function replacementIndexes(
  paragraphs: readonly ParagraphSnapshot[],
  formatText: (text: string) => string,
  liveText: (index: number) => string,
): number[] {
  const indexes: number[] = [];
  paragraphs.forEach((para, index) => {
    if (!shouldFormatParagraph(para.text, para)) {
      return;
    }
    const formatted = formatText(para.text);
    if (shouldReplaceText(para.text, liveText(index), formatted)) {
      indexes.push(index);
    }
  });
  return indexes;
}
