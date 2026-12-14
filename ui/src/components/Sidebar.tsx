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
      <div className="sidebar-inner">
        <nav className="sidebar-nav" aria-label="Разделы">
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
                title={collapsed ? item.title : item.description}
                aria-current={active ? "page" : undefined}
              >
                <span className="sidebar-item-icon">
                  <Icon name={item.icon} className="h-[18px] w-[18px]" />
                </span>
                {!collapsed && <span className="sidebar-item-label">{item.title}</span>}
                {active && <span className="sidebar-active-bar" />}
              </button>
            );
          })}
        </nav>

        <div className="sidebar-footer">
          <button
            type="button"
            className={`sidebar-toggle ${collapsed ? "justify-center" : ""}`}
            onClick={onToggle}
            title={collapsed ? "Развернуть меню" : "Свернуть меню"}
            aria-label={collapsed ? "Развернуть меню" : "Свернуть меню"}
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
