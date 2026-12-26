import { tr } from "./i18n";
import { useRef, useState } from "react";
import { api, errMsg } from "./api";
import type { Mode, ModeView } from "./types";

export function MemoryModes({ project, onChange }: { project: string; onChange: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [view, setView] = useState<ModeView>();
  const [mode, setMode] = useState<Mode>("Personal");
  const [files, setFiles] = useState<string[]>([]);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  async function request(target?: Mode, token?: string) {
    if (busy) return;
    setBusy(true);
    setError("");
    if (!target) {
      setView(undefined);
      dialog.current?.showModal();
    }
    try {
      const next = await api.memoryMode(project, target, target === "Shared" ? files : [], token);
      setView(next);
      if (!target) {
        setMode(next.mode);
        setFiles(next.shared.filter(f => f in next.counts));
      }
      if (token) {
        dialog.current?.close();
        onChange();
      }
    } catch (e) {
      setError(errMsg(e));
      resetPreview();
    } finally { setBusy(false); }
  }

  function resetPreview() {
    setView(v => v && { ...v, preview: undefined });
  }
  const preview = view?.preview;
  return <>
    <button disabled={busy} onClick={() => void request()}>{tr("Memory mode…")}</button>
    <dialog className="modal-card memory-preview" ref={dialog} aria-label={tr("Memory mode")}
      onCancel={e => { if (busy) e.preventDefault(); }}>
      <div className="modal-head">
        <h3>{tr("Memory mode")} {view && "· " + tr(view.mode)}</h3>
        <button disabled={busy} onClick={() => dialog.current?.close()}>{tr("Cancel")}</button>
      </div>
      <div className="modal-body">
        {view && <>
          <select aria-label={tr("Mode")} value={mode} disabled={busy} onChange={e => {
            resetPreview(); setError(""); setMode(e.target.value as Mode);
          }}>
            <option value="Personal">{tr("Personal")}</option><option value="Shared">{tr("Shared")}</option><option value="Disabled">{tr("Disabled")}</option>
          </select>
          {mode === "Personal" && <p>{tr("Keep memory on this computer. Ignore untracked memory files in Git.")}</p>}
          {mode === "Disabled" && <p>{tr("Keep existing data. Stop memory in context, search and writes, including handoff notes. Enable Personal or Shared to resume.")}</p>}
          {mode === "Shared" && <>
            <p>{tr("Git can see each checked file in full, including archives, authors and future entries. Review the files before staging them yourself.")}</p>
            <p>{tr("For individual entries, export memory outside the project and copy only the selected entries to a separate file.")}</p>
            {Object.entries(view.counts).map(([file, count]) =>
              <div key={file}><label><input type="checkbox" disabled={busy} checked={files.includes(file)}
                onChange={e => {
                  resetPreview(); setError("");
                  setFiles(e.target.checked ? [...files, file] : files.filter(f => f !== file));
                }} /> {file} · {count}</label></div>)}
            {!Object.keys(view.counts).length && <p>{tr("No memory files yet.")}</p>}
          </>}
          <p>{tr("Ignore rules cannot hide tracked files or erase Git history. Project rules can affect other clones. Nothing is staged or committed.")}</p>
          {preview && <>
            <strong>{tr("Effective Git rules and tracked files")}</strong>
            <code>{preview.rules || tr("No applicable rules checked.")}</code>
            <strong>{tr("Proposed changes")}</strong>
            <code>{preview.diff || tr("Local mode only. No rule edits.")}</code>
          </>}
        </>}
        {error && <p className="setup-error" role="alert">{error}</p>}
        {busy && <p role="status">{tr("Checking memory…")}</p>}
      </div>
      {view && <button className="primary" disabled={busy || (mode === "Shared" && !files.length)}
        onClick={() => void request(mode, preview?.token)}>{preview ? tr("Apply ") + tr(mode) : tr("Preview mode")}</button>}
    </dialog>
  </>;
}
