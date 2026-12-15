import { Icon } from "./Icon";
import { useI18n } from "../lib/i18n";
import { VIEWS, type ViewId } from "../lib/views";

interface SidebarProps {
  view: ViewId;
  collapsed: boolean;
  onChange: (view: ViewId) => void;
  onToggle: () => void;
}

export default function Sidebar({ view, collapsed, onChange, onToggle }: SidebarProps) {
  const { t } = useI18n();

  return (
    <aside className={`sidebar ${collapsed ? "is-collapsed" : ""}`}>
      <div className="sidebar-inner">
        <nav className="sidebar-nav" aria-label={t("Sections", "Разделы")}>
          {VIEWS.map((item) => {
            const active = item.id === view;
            const title =
              item.id === "dialogue"
                ? t(item.title, "Диалог")
                : t(item.title, "Настройки");
            const description =
              item.id === "dialogue"
                ? t(item.description, "Голос и переписка")
                : t(item.description, "Модели, звук и сервисы");
            return (
              <button
                key={item.id}
                type="button"
                className={`sidebar-item ${active ? "is-active" : ""} ${
                  collapsed ? "is-icon-only" : ""
                }`}
                onClick={() => onChange(item.id)}
                title={collapsed ? title : description}
                aria-current={active ? "page" : undefined}
              >
                <span className="sidebar-item-icon">
                  <Icon name={item.icon} className="h-[18px] w-[18px]" />
                </span>
                {!collapsed && <span className="sidebar-item-label">{title}</span>}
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
            title={collapsed ? t("Expand menu", "Развернуть меню") : t("Collapse menu", "Свернуть меню")}
            aria-label={collapsed ? t("Expand menu", "Развернуть меню") : t("Collapse menu", "Свернуть меню")}
          >
            <Icon
              name={collapsed ? "chevronRight" : "chevronLeft"}
              className="h-[17px] w-[17px]"
            />
            {!collapsed && <span>{t("Collapse", "Свернуть")}</span>}
          </button>
        </div>
      </div>
    </aside>
  );
}
