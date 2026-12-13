import type { Category } from "../types";

interface Props {
  root: string | null;
  categories: Category[];
  selected: string;
  onSelect: (path: string) => void;
  onChooseRoot: () => void;
  onCreate: () => void;
  onOpenTrash: () => void;
}

export function Sidebar({ root, categories, selected, onSelect, onChooseRoot, onCreate, onOpenTrash }: Props) {
  return (
    <aside className="sidebar">
      <div className="brand">
        <span className="brand-mark">S</span>
        <div><strong>Sonidos</strong><small>soundboard local</small></div>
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
              style={{ paddingLeft: 14 + depth * 15 }}
              onClick={() => onSelect(category.relativePath)}
              title={category.relativePath}
            >
              <span>▸</span><span className="truncate">{category.name}</span><em>{category.childCount}</em>
            </button>
          );
        })}
      </nav>
      <div className="sidebar-bottom">
        <button onClick={onOpenTrash}><span>♲</span> Papelera</button>
        <button onClick={onChooseRoot}><span>⌁</span> {root ? "Cambiar carpeta" : "Elegir carpeta"}</button>
        {root && <small title={root} className="root-path">{root}</small>}
      </div>
    </aside>
  );
}
