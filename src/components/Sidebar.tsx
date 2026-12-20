import { getVersion } from "@tauri-apps/api/app";
import { useEffect, useState, type ReactNode } from "react";
import { displayPath } from "../libraryDisplay";
import type { Category } from "../types";
import { Icon } from "./Icon";

interface Props {
  root: string | null;
  categories: Category[];
  selected: string;
  onSelect: (path: string) => void;
  onChooseRoot: () => void;
  onCreate: () => void;
  onOpenTrash: () => void;
  importControls: ReactNode;
  width: number;
  maxWidth: number;
  onResize: (width: number) => void;
}

export const minSidebarWidth = 156;

export function Sidebar({ root, categories, selected, onSelect, onChooseRoot, onCreate, onOpenTrash, importControls, width, maxWidth, onResize }: Props) {
  const [version, setVersion] = useState<string>();
  const shownRoot = root ? displayPath(root) : "";

  useEffect(() => {
    void getVersion().then(setVersion, () => setVersion(undefined));
  }, []);

  return (
    <aside className="sidebar">
      <div className="brand">
        <span className="brand-mark">S</span>
        <div>
          <strong>Sonidos</strong>
          {version && <small>Versión {version}</small>}
        </div>
      </div>
      <div className="library-heading">
        <span>BIBLIOTECA</span>
        <button className="icon-button" onClick={onCreate} disabled={!root} title="Nueva categoría">＋</button>
      </div>
      <nav className="category-list" aria-label="Categorías">
        <button className={selected === "" ? "active" : ""} onClick={() => onSelect("")}>
          <span>♫</span><span>Todos los sonidos</span>
        </button>
        {categories.map((category) => {
          const depth = category.relativePath.split("\\").length - 1;
          return (
            <button
              key={category.relativePath}
              className={selected === category.relativePath ? "active" : ""}
              style={{ paddingLeft: 10 + Math.min(depth * 12, Math.floor(width / 4)) }}
              onClick={() => onSelect(category.relativePath)}
              title={displayPath(category.relativePath)}
            >
              <Icon name="folder" size={14} /><span className="truncate">{category.name}</span><em>{category.childCount}</em>
            </button>
          );
        })}
      </nav>
      <div className="sidebar-footer">
        {importControls}
        <div className="sidebar-bottom">
          <button onClick={onOpenTrash}><Icon name="trash" /><span>Papelera</span></button>
          <button onClick={onChooseRoot}><Icon name="changeFolder" /><span>{root ? "Cambiar directorio de sonidos" : "Elegir directorio de sonidos"}</span></button>
          {root && <small title={shownRoot} className="root-path">{shownRoot}</small>}
        </div>
      </div>
      <div
        className="sidebar-resizer" role="separator" tabIndex={0} aria-label="Ancho de la barra lateral"
        aria-orientation="vertical" aria-valuemin={minSidebarWidth} aria-valuemax={maxWidth} aria-valuenow={width}
        onPointerDown={(event) => {
          if (event.button === 0) event.currentTarget.setPointerCapture(event.pointerId);
        }}
        onPointerMove={(event) => {
          if (event.currentTarget.hasPointerCapture(event.pointerId)) {
            onResize(event.clientX - event.currentTarget.parentElement!.getBoundingClientRect().left);
          }
        }}
        onKeyDown={(event) => {
          const widths: Record<string, number> = { ArrowLeft: width - 16, ArrowRight: width + 16, Home: minSidebarWidth, End: maxWidth };
          if (widths[event.key] !== undefined) {
            event.preventDefault();
            onResize(widths[event.key]);
          }
        }}
      />
    </aside>
  );
}
