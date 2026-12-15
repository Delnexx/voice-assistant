import { useEffect, useState } from "react";
import { useI18n } from "../lib/i18n";

function keyName(event: KeyboardEvent): string | null {
  if (event.code.startsWith("Key")) return event.code.slice(3).toUpperCase();
  if (event.code.startsWith("Digit")) return event.code.slice(5);
  if (event.code.startsWith("F") && /^F([1-9]|1[0-9]|2[0-4])$/.test(event.code)) {
    return event.code;
  }
  switch (event.code) {
    case "Space":
      return "Space";
    case "Enter":
      return "Enter";
    case "Tab":
      return "Tab";
    case "Backspace":
      return "Backspace";
    case "Delete":
      return "Delete";
    case "Insert":
      return "Insert";
    case "Home":
      return "Home";
    case "End":
      return "End";
    case "PageUp":
      return "PageUp";
    case "PageDown":
      return "PageDown";
    case "ArrowUp":
      return "Up";
    case "ArrowDown":
      return "Down";
    case "ArrowLeft":
      return "Left";
    case "ArrowRight":
      return "Right";
    case "Minus":
      return "-";
    case "Equal":
      return "=";
    case "BracketLeft":
      return "[";
    case "BracketRight":
      return "]";
    case "Semicolon":
      return ";";
    case "Quote":
      return "'";
    case "Comma":
      return ",";
    case "Period":
      return ".";
    case "Slash":
      return "/";
    case "Backslash":
      return "\\";
    case "Backquote":
      return "`";
    default:
      return null;
  }
}

export function HotkeyCapture({
  value,
  onChange,
  allowSingleKey = false,
  className = "",
}: {
  value: string;
  onChange: (combo: string) => void;
  allowSingleKey?: boolean;
  className?: string;
}) {
  const { t } = useI18n();
  const [capturing, setCapturing] = useState(false);

  useEffect(() => {
    if (!capturing) return;
    const onKeyDown = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.key === "Escape") {
        setCapturing(false);
        return;
      }
      if (["Control", "Shift", "Alt", "Meta"].includes(event.key)) return;
      const key = keyName(event);
      if (!key) return;
      const parts: string[] = [];
      if (event.ctrlKey) parts.push("Ctrl");
      if (event.altKey) parts.push("Alt");
      if (event.shiftKey) parts.push("Shift");
      if (event.metaKey) parts.push("Super");
      const isFunctionKey = /^F([1-9]|1[0-9]|2[0-4])$/.test(key);
      const safeSingleKey = allowSingleKey && ["Pause", "ScrollLock"].includes(key);
      if (parts.length === 0 && !isFunctionKey && !safeSingleKey) return;
      parts.push(key);
      onChange(parts.join("+"));
      setCapturing(false);
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [allowSingleKey, capturing, onChange]);

  return (
    <button
      type="button"
      className={`hotkey-capture ${capturing ? "is-capturing" : ""} ${className}`}
      onClick={() => setCapturing((current) => !current)}
      onBlur={() => setCapturing(false)}
      aria-label={t("Assign keyboard shortcut", "Назначить сочетание клавиш")}
    >
      <span className="hotkey-capture-value">
        {capturing
          ? t("Press a shortcut… (Esc to cancel)", "Нажмите сочетание… (Esc — отмена)")
          : value
              .split("+")
              .filter(Boolean)
              .map((part, index) => (
                <span key={`${part}-${index}`} className="hotkey-chip">
                  {part}
                </span>
              ))}
      </span>
      <span className="hotkey-capture-hint">
        {capturing ? t("Recording", "Запись") : t("Change", "Изменить")}
      </span>
    </button>
  );
}
