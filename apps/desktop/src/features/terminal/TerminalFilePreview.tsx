import { useEffect, useMemo, useRef, useState } from "react";
import { SourceEditor, type SourceEditorProps } from "../editor/SourceEditor";
import { sourceSelection } from "../../app/continuity";
import type { FileLink } from "../../bridge/pty";
import { useI18n } from "../../i18n";

const TEXT_LIMIT = 1024 * 1024;

function decodePreview(bytes: ArrayBuffer) {
  const data = new Uint8Array(bytes);
  const head = String.fromCharCode(...data.subarray(0, 12));
  const mime = head.startsWith("\x89PNG\r\n\x1a\n") ? "image/png"
    : head.startsWith("\xff\xd8\xff") ? "image/jpeg"
    : /^GIF8[79]a/.test(head) ? "image/gif"
    : head.startsWith("RIFF") && head.slice(8) === "WEBP" ? "image/webp"
    : head.startsWith("BM") && data.length >= 26 && data[6] === 0 && data[7] === 0 ? "image/bmp"
    : head.startsWith("\0\0\x01\0") ? "image/x-icon" : null;
  if (mime) return { mime };
  const truncated = data.length > TEXT_LIMIT;
  try {
    const encoding = head.startsWith("\xff\xfe") ? "utf-16le" : head.startsWith("\xfe\xff") ? "utf-16be" : "utf-8";
    const text = new TextDecoder(encoding, { fatal: true })
      .decode(data.subarray(0, TEXT_LIMIT), { stream: truncated });
    if (!text.includes("\0")) return { text: text.replace(/\r\n?/g, "\n"), truncated };
  } catch { /* Unsupported text encoding. */ }
  return null;
}

type PreviewProps = Pick<SourceEditorProps,
  "capturePosition" | "restorePosition" | "canGoBack" | "canGoForward" | "onNavigateBack" |
  "onNavigateForward" | "overGraph" | "pinned" | "canPin" | "onTogglePin" | "onClose"
> & { link: FileLink; bytes: ArrayBuffer };

export default function TerminalFilePreview({ link, bytes, ...controls }: PreviewProps) {
  const { t } = useI18n();
  const image = useRef<HTMLImageElement>(null);
  const [actual, setActual] = useState(false);
  const [failed, setFailed] = useState(false);
  const preview = useMemo(() => decodePreview(bytes), [bytes]);
  const path = link.rawPath.replace(/\\/g, "/");
  const selection = useMemo(() => preview?.text !== undefined && !controls.restorePosition
    ? sourceSelection(preview.text, link.line, 1, link.col) : undefined, [preview, link, controls.restorePosition]);

  useEffect(() => {
    if (!preview?.mime || !image.current) return;
    const url = URL.createObjectURL(new Blob([bytes], { type: preview.mime }));
    image.current.src = url;
    return () => URL.revokeObjectURL(url);
  }, [bytes, preview]);

  const actions = preview?.mime && !failed && (
    <button type="button" className="ae-top-action" onClick={() => setActual(!actual)}>
      {t(actual ? "term.imageFit" : "term.imageActual")}
    </button>
  );
  const content = !preview || failed ? (
    <p role="alert" className="ae-empty-hint">{t(failed ? "term.imageInvalid" : "term.previewBinary")}</p>
  ) : preview.mime ? (
    <div className="ae-file-image ae-scroll">
      <img ref={image} alt={path.split("/").at(-1)} className={actual ? "actual" : undefined}
        onError={() => setFailed(true)} />
    </div>
  ) : undefined;

  return (
    <SourceEditor {...controls} path={path} text={preview?.text ?? ""} selectedUtf16={selection}
      readOnly preview={{ content, actions }} readOnlyReason={preview?.truncated ? t("term.previewTruncated") : null}
      baseHash="" revision={0} newline="LF" dirty={false} saving={false} saveStatus=""
      onChangeText={() => {}} onSave={() => {}} />
  );
}
