import { useState } from "react";
import { tr } from "./i18n";

export function ProjectPath({ path }: { path: string }) {
  const [result, setResult] = useState("");
  const split = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  const tail = split > 0 ? path.slice(split) : path;
  const short = path.length > 32 && path.length - tail.length > 12 ? path.slice(0, 10) + "…" + tail : path;
  return <div className="path">
    <button className="ghost" title={path} aria-label={tr("Copy path") + " " + path}
      onClick={async () => {
        try { await navigator.clipboard.writeText(path); setResult("Copied"); }
        catch { setResult("Copy failed"); }
      }} onBlur={() => setResult("")}>
      <span className="compact-path">{short}</span><span className="full-path">{path}</span>
      <span aria-live="polite">{tr(result || "Copy path")}</span>
    </button>
  </div>;
}
