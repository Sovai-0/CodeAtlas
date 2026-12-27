import { useEffect, useImperativeHandle, useRef, type Ref } from "react";
import cytoscape, { type Core, type EdgeSingular } from "cytoscape";
import type { Confidence, GraphData, GraphEdge, GraphNode } from "./types";

const KIND_COLORS: Record<string, string> = {
  file: "#6b7bd6", module: "#9b6bd6", function: "#2fa37a", method: "#2fa37a",
  class: "#d68a2f", struct: "#d68a2f", interface: "#d6602f", test: "#c94f8a",
};
const colorFor = (k: string) => KIND_COLORS[k] ?? "#7a8699";

type Point = { x: number; y: number };
export type Camera = { zoom: number; pan: Point; positions: Map<string, Point> };
export interface Controls {
  snapshot: () => Camera;
  zoom: (factor: number) => void;
  fit: () => void;
  center: (id: string) => void;
  reset: () => void;
  png: (full: boolean) => Promise<Uint8Array>;
}

interface Props {
  controls: Ref<Controls>;
  view: { camera?: Camera };
  onMenu: (node: GraphNode, point: Point) => void;
  selected?: string;
  data: GraphData | null;
  dark: boolean;
  onSelect: (n: GraphNode) => void;
  onExpand: (n: GraphNode) => void;
  onEdge: (e: GraphEdge) => void;
}

export default function GraphView({ data, view, controls, selected, dark, onSelect, onExpand, onEdge, onMenu }: Props) {
  const host = useRef<HTMLDivElement>(null);
  const cy = useRef<Core | null>(null);
  const cbs = useRef({ onSelect, onExpand, onEdge, onMenu });
  cbs.current = { onSelect, onExpand, onEdge, onMenu };
  const previous = useRef<Props["view"]>();
  const initial = useRef<{ zoom: number; pan: Point }>();
  function snapshot() {
    const c = cy.current!;
    const positions = new Map<string, Point>();
    c.nodes(":childless").forEach(n => { positions.set(n.id(), { ...n.position() }); });
    return { zoom: c.zoom(), pan: { ...c.pan() }, positions };
  }
  useImperativeHandle(controls, () => ({
    snapshot,
    zoom(factor) {
      const c = cy.current!;
      c.zoom({ level: c.zoom() * factor, renderedPosition: { x: c.width()/2, y: c.height()/2 } });
    },
    fit() { cy.current!.fit(undefined, 32); },
    center(id) { const c = cy.current!; c.center(c.getElementById(id)); },
    reset() { if (initial.current) cy.current!.viewport(initial.current); },
    async png(full) {
      const c = cy.current!;
      const box = full ? c.elements().boundingBox() : { w: c.width(), h: c.height() };
      const scale = Math.min(2, 8192 / Math.max(box.w, box.h), Math.sqrt(32000000 / (box.w * box.h)));
      const blob = await c.png({ output: "blob-promise", full, scale, bg: dark ? "#12151c" : "#fff" });
      return new Uint8Array(await blob.arrayBuffer());
    },
  }), [dark]);
  const nodes = useRef(new Map<string, GraphNode>());

  useEffect(() => {
    if (!host.current) return;
    const c = cytoscape({ container: host.current, wheelSensitivity: 0.3, minZoom: 0.001, maxZoom: 3 });
    c.on("tap", "node", (e) => { const n = nodes.current.get(e.target.id()); if (n) cbs.current.onSelect(n); });
    c.on("dbltap", "node", (e) => { const n = nodes.current.get(e.target.id()); if (n) cbs.current.onExpand(n); });
    c.on("tap", "edge", (e) => { cbs.current.onEdge(e.target.data("edge")); });
    c.on("cxttap", "node", e => {
      const n = nodes.current.get(e.target.id());
      if (n) cbs.current.onMenu(n, { x: e.originalEvent.clientX, y: e.originalEvent.clientY });
    });
    c.on("select", "node", (e) => {
      c.elements().addClass("dimmed");
      e.target.closedNeighborhood().removeClass("dimmed");
    });
    c.on("unselect", "node", () => c.elements().removeClass("dimmed"));
    let resizeFrame = 0;
    const observer = new ResizeObserver(() => {
      cancelAnimationFrame(resizeFrame);
      resizeFrame = requestAnimationFrame(() => {
        c.resize();
      });
    });
    observer.observe(host.current);
    cy.current = c;
    return () => {
      cancelAnimationFrame(resizeFrame);
      observer.disconnect();
      c.destroy();
      previous.current = undefined;
      cy.current = null;
    };
  }, []);

  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    const text = dark ? "#e6e9ef" : "#1d2430";
    const edge = dark ? "#8496b1" : "#71839c";
    c.style([
      { selector: "node", style: {
        "background-color": "data(color)", label: "data(label)", color: text, "font-size": 12,
        "text-valign": "bottom", "text-margin-y": 4, "text-outline-width": 2,
        "text-outline-color": dark ? "#12151c" : "#ffffff", width: 22, height: 22,
        "border-width": 1, "border-color": dark ? "#12151c" : "#fff" } },
      { selector: "node[box]", style: { shape: "round-rectangle" } },
      { selector: "node[test]", style: { shape: "diamond" } },
      { selector: "node:selected", style: { "border-width": 3, "border-color": "#ffb020" } },
      { selector: "edge", style: {
        width: (element: EdgeSingular) => element.data("w"), "line-color": edge, "target-arrow-color": edge, "target-arrow-shape": "triangle",
        "curve-style": "bezier", opacity: (element: EdgeSingular) => element.data("op") } },
      { selector: "edge[low]", style: { "line-style": "dashed" } },
      { selector: "edge:selected", style: { "line-color": "#4ea0d7", "target-arrow-color": "#4ea0d7", width: 3 } },
      { selector: ".dimmed", style: { opacity: 0.5 } },
      { selector: ":parent", style: { "background-opacity": 0.1, "border-width": 1, "border-color": edge } },
    ]);
  }, [dark]);

  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    if (!data) { c.elements().remove(); previous.current = undefined; return; }
    const refresh = previous.current === view && c.nodes().length > 0;
    const camera = refresh ? snapshot() : view.camera;
    previous.current = view;
    const start = performance.now();
    nodes.current = new Map(data.nodes.map((n) => [n.id, n]));
    const tests = new Set(data.edges.filter(e => e.kind === "test").map(e => e.source));
    const confidence: Record<Confidence, number> = { explicit: 1, resolved: 0.7, inferred: 0.35 };
    const groups = Array.from(new Set(data.nodes.flatMap((node) => {
      const group = node.metadata?.group;
      return typeof group === "string" ? [group] : [];
    })));
    c.batch(() => {
      c.elements().remove();
      c.add(groups.map((label) => ({ data: { id: "group:" + label, label, color: "#758294" } })));
      // Put the first seed in the middle of a small neighbourhood. Use a
      // bounded grid for larger views instead of an iterative force simulation.
      const ordered = groups.length ? [...data.nodes].sort((a,b) =>
        String(a.metadata?.group ?? "").localeCompare(String(b.metadata?.group ?? ""))) : data.nodes;
      const cols = Math.ceil(Math.sqrt(ordered.length));
      const sizes = new Map<string, number>();
      for (const n of ordered) {
        const group = n.metadata?.group;
        if (typeof group === "string") sizes.set(group, (sizes.get(group) ?? 0) + 1);
      }
      const bottom = camera ? Math.max(0, ...Array.from(camera.positions.values(), p => p.y)) + 110 : 0;
      let slot = 0;
      c.add(ordered.map((n, i) => {
        const group = n.metadata?.group;
        let position = camera?.positions.get(n.id);
        if (!position) {
          if (typeof group === "string" && group !== ordered[i-1]?.metadata?.group && slot % cols + sizes.get(group)! > cols) {
            slot = Math.ceil(slot / cols) * cols;
          }
          const row = Math.floor(slot / cols);
          position = { x: slot % cols * 190 + row % 2 * 48, y: bottom + row * 110 };
          if (!camera && !groups.length && ordered.length <= 10 && i) {
            const angle = (i - 1) * 2 * Math.PI / (ordered.length - 1) + Math.PI / 8;
            const radius = Math.max(155, 29 * ordered.length);
            position = { x: radius * Math.cos(angle), y: radius * .8 * Math.sin(angle) };
          }
          slot++;
        }
        const box = ["file","module"].includes(n.kind);
        const test = !box && (n.kind === "test" || tests.has(n.id));
        return { position, data: {
          id: n.id, label: n.name, color: colorFor(test ? "test" : n.kind),
          ...(box ? { box: 1 } : test ? { test: 1 } : {}),
          parent: typeof group === "string" ? "group:" + group : undefined,
        } };
      }));
      c.add(data.edges.filter((e) => nodes.current.has(e.source) && nodes.current.has(e.target)).map((e, i) => {
        const k = confidence[e.confidence];
        return { data: { id: "edge:" + i, edge: e, source: e.source, target: e.target, w: 1 + k, op: 0.4 + k * 0.5, ...(k < 0.5 ? { low: 1 } : {}) } };
      }));
    });
    if (!data.nodes.length) return;
    c.resize();
    if (!refresh) {
      c.fit(undefined, 32);
      initial.current = { zoom: c.zoom(), pan: { ...c.pan() } };
      const el = host.current!;
      el.dataset.layouts = String(Number(el.dataset.layouts ?? 0) + 1);
      el.dataset.layoutMs = (performance.now() - start).toFixed(1);
    }
    if (camera) c.viewport({ zoom: camera.zoom, pan: { ...camera.pan } });
  }, [data, view]);

  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    c.nodes(":selected").unselect();
    if (selected) c.getElementById(selected).select();
  }, [data, selected]);

  return <div className="graph" ref={host} />;
}
