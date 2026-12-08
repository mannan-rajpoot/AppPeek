import { Square, Video, X } from "lucide-react";

export const fmtTime = (s) =>
  `${String(Math.floor(s / 60)).padStart(2, "0")}:${String(Math.floor(s % 60)).padStart(2, "0")}`;

export function RecToast({ rec, className = "" }) {
  if (!rec.toast) return null;
  return (
    <div
      className={`rec-toast is-${rec.toast.kind} ${className}`}
      role="status"
    >
      <span style={{ whiteSpace: "pre-line" }}>{rec.toast.text}</span>
      <button aria-label="Dismiss" onClick={rec.dismiss}>
        <X size={12} />
      </button>
    </div>
  );
}

// Toolbar: [ ● Record ]. One click records the running app. There are no settings: AppPeek picks the
// best resolution and frame rate this PC can keep smooth (default 720p · 30 fps) and the look is fixed.
export default function RecordControls({ rec, disabled }) {
  const st = rec.state;
  const label =
    st === "recording"
      ? "Stop recording (Ctrl+Shift+E)"
      : st === "countdown"
        ? "Cancel"
        : "Record the app UI as a video (Ctrl+Shift+E)";

  return (
    <div className="tb-menu rec">
      <button
        className={`rec-btn ${st === "recording" ? "is-rec" : ""} ${st === "countdown" ? "is-count" : ""}`}
        title={label}
        aria-label={label}
        onClick={rec.toggle}
        disabled={disabled || st === "starting" || st === "saving"}
      >
        {st === "recording" ? (
          <>
            <i className="rec-dot" />
            <span className="rec-time">{fmtTime(rec.elapsed)}</span>
            <Square size={10} fill="currentColor" />
          </>
        ) : st === "countdown" ? (
          <span className="rec-count">{rec.count}</span>
        ) : st === "starting" || st === "saving" ? (
          <span className="spinner" />
        ) : (
          <>
            <Video size={15} />
            <span>Record</span>
          </>
        )}
      </button>
      <RecToast rec={rec} />
    </div>
  );
}