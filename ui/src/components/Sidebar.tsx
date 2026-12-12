import { Icon } from "./Icon";
import { VIEWS, type ViewId } from "../lib/views";

interface SidebarProps {
  view: ViewId;
  collapsed: boolean;
  onChange: (view: ViewId) => void;
  onToggle: () => void;
}

export default function Sidebar({ view, collapsed, onChange, onToggle }: SidebarProps) {
  return (
    <aside className={`sidebar ${collapsed ? "is-collapsed" : ""}`}>
      <div className="flex h-full flex-col">
        <nav className="flex flex-1 flex-col gap-1 px-2 pt-3" aria-label="Разделы">
          {VIEWS.map((item) => {
            const active = item.id === view;
            return (
              <button
                key={item.id}
                type="button"
                className={`sidebar-item ${active ? "is-active" : ""} ${
                  collapsed ? "is-icon-only" : ""
                }`}
                onClick={() => onChange(item.id)}
                title={collapsed ? item.title : undefined}
                aria-current={active ? "page" : undefined}
              >
                <span className="sidebar-item-icon">
                  <Icon name={item.icon} className="h-[19px] w-[19px]" />
                </span>
                {!collapsed && (
                  <span className="min-w-0 flex-1 text-left">
                    <span className="block truncate text-[12.5px] font-medium text-slate-100/90">
                      {item.title}
                    </span>
                    <span className="mt-0.5 block truncate text-[10.5px] text-slate-500">
                      {item.description}
                    </span>
                  </span>
                )}
                {active && <span className="sidebar-active-bar" />}
              </button>
            );
          })}
        </nav>

        <div className="border-t border-white/[0.055] p-2">
          <button
            type="button"
            className={`sidebar-toggle ${collapsed ? "justify-center" : ""}`}
            onClick={onToggle}
            title={collapsed ? "Развернуть меню" : "Свернуть меню"}
          >
            <Icon
              name={collapsed ? "chevronRight" : "chevronLeft"}
              className="h-[17px] w-[17px]"
            />
            {!collapsed && <span>Свернуть</span>}
          </button>
        </div>
      </div>
    </aside>
  );
}
