export async function copyOutput(selection: string, recent: () => Promise<string>, write: (text: string) => Promise<void>) {
  try {
    const text = selection || await recent();
    if (!selection && !text.trim()) return { key: "term.noRecentOutput" } as const;
    await write(text);
    return selection ? { key: "term.copiedSel" } as const
      : { key: "term.copiedRecent", count: text.length } as const;
  } catch {
    return { key: "term.copyFailed" } as const;
  }
}
