import type { ReactNode } from "react";

export type IconName =
  | "dialogue"
  | "sound"
  | "bell"
  | "computer"
  | "settings"
  | "chevronLeft"
  | "chevronRight"
  | "chevronDown"
  | "speaker"
  | "mic"
  | "micOff"
  | "send"
  | "stop"
  | "trash"
  | "refresh"
  | "volume"
  | "service"
  | "key"
  | "keyboard"
  | "check"
  | "close"
  | "minimize"
  | "maximize"
  | "restore"
  | "download"
  | "plus"
  | "history"
  | "paperclip"
  | "file"
  | "image"
  | "spark"
  | "globe";

const paths: Record<IconName, ReactNode> = {
  dialogue: (
    <>
      <path d="M4 6.5A2.5 2.5 0 0 1 6.5 4h11A2.5 2.5 0 0 1 20 6.5v6a2.5 2.5 0 0 1-2.5 2.5H9l-5 4v-12Z" />
      <path d="M8 8.5h8M8 11.5h5" />
    </>
  ),
  sound: (
    <>
      <path d="M4 10v4h3l4 3V7L7 10H4Z" />
      <path d="M15 9.2a4 4 0 0 1 0 5.6M17.8 6.8a7.6 7.6 0 0 1 0 10.4" />
    </>
  ),
  bell: (
    <>
      <path d="M6.5 10a5.5 5.5 0 0 1 11 0c0 4 1.5 5.5 1.5 5.5H5S6.5 14 6.5 10Z" />
      <path d="M10 19a2.2 2.2 0 0 0 4 0" />
    </>
  ),
  computer: (
    <>
      <rect x="3" y="4.5" width="18" height="12" rx="2.5" />
      <path d="M8 20h8M12 16.5V20" />
    </>
  ),
  settings: (
    <>
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.7 1.7 0 0 0 .34 1.88l.06.06-2.83 2.83-.06-.06a1.7 1.7 0 0 0-1.88-.34 1.7 1.7 0 0 0-1.03 1.56V21h-4v-.08A1.7 1.7 0 0 0 9 19.37a1.7 1.7 0 0 0-1.88.34l-.06.06-2.83-2.83.06-.06A1.7 1.7 0 0 0 4.63 15a1.7 1.7 0 0 0-1.56-1.03H3v-4h.08A1.7 1.7 0 0 0 4.63 9a1.7 1.7 0 0 0-.34-1.88l-.06-.06 2.83-2.83.06.06A1.7 1.7 0 0 0 9 4.63h.01A1.7 1.7 0 0 0 10.05 3H14v.08A1.7 1.7 0 0 0 15 4.63a1.7 1.7 0 0 0 1.88-.34l.06-.06 2.83 2.83-.06.06A1.7 1.7 0 0 0 19.37 9v.01A1.7 1.7 0 0 0 21 10.05V14h-.08A1.7 1.7 0 0 0 19.4 15Z" />
    </>
  ),
  chevronLeft: <path d="m14.5 6.5-5.5 5.5 5.5 5.5" />,
  chevronRight: <path d="m9.5 6.5 5.5 5.5-5.5 5.5" />,
  chevronDown: <path d="m7 9.5 5 5 5-5" />,
  speaker: (
    <>
      <path d="M4 10v4h3l4 3V7L7 10H4Z" />
      <path d="M15 9.2a4 4 0 0 1 0 5.6" />
    </>
  ),
  mic: (
    <>
      <rect x="9" y="3.5" width="6" height="11" rx="3" />
      <path d="M5.5 11.5a6.5 6.5 0 0 0 13 0M12 18v2.5M9 20.5h6" />
    </>
  ),
  micOff: (
    <>
      <path d="M9 5.5A3 3 0 0 1 15 5v5.2M9 9.5v2a3 3 0 0 0 4.8 2.4" />
      <path d="M5.5 11.5a6.5 6.5 0 0 0 9.7 5.6M12 18v2.5M9 20.5h6M4 3l16 18" />
    </>
  ),
  send: <path d="m4 4 16 8-16 8 3-8-3-8Zm3 8h13" />,
  stop: <rect x="6.5" y="6.5" width="11" height="11" rx="2" fill="currentColor" stroke="none" />,
  trash: (
    <>
      <path d="M4.5 7h15M9 7V4.5h6V7M7 7l.8 13h8.4L17 7" />
      <path d="M10 10.5v6M14 10.5v6" />
    </>
  ),
  refresh: (
    <>
      <path d="M20 11a8 8 0 0 0-14.7-4.2L3 9" />
      <path d="M3 4v5h5M4 13a8 8 0 0 0 14.7 4.2L21 15" />
      <path d="M21 20v-5h-5" />
    </>
  ),
  volume: (
    <>
      <path d="M4 10v4h3l4 3V7L7 10H4Z" />
      <path d="M15 9.2a4 4 0 0 1 0 5.6M17.8 6.8a7.6 7.6 0 0 1 0 10.4" />
    </>
  ),
  service: (
    <>
      <path d="M12 3v5M12 16v5M4.9 7.2l3.5 3.5M15.6 13.3l3.5 3.5M3 12h5M16 12h5M4.9 16.8l3.5-3.5M15.6 10.7l3.5-3.5" />
      <circle cx="12" cy="12" r="3.2" />
    </>
  ),
  key: (
    <>
      <circle cx="8" cy="15" r="3.5" />
      <path d="m10.5 12.5 8.5-8.5M16 7l3 3M13.8 9.2l2.2 2.2" />
    </>
  ),
  keyboard: (
    <>
      <rect x="3" y="6" width="18" height="12" rx="2.5" />
      <path d="M6.5 9.5h.01M10 9.5h.01M13.5 9.5h.01M17 9.5h.01M6.5 12.5h.01M10 12.5h.01M13.5 12.5h.01M17 12.5h.01M8 15.5h8" />
    </>
  ),
  check: <path d="m5 12.5 4.2 4L19 7" />,
  close: <path d="m6 6 12 12M18 6 6 18" />,
  minimize: <path d="M5 12h14" />,
  maximize: <rect x="5.5" y="5.5" width="13" height="13" rx="1.5" />,
  restore: (
    <>
      <rect x="4.5" y="8" width="11" height="11" rx="1.5" />
      <path d="M8.5 8V5.5h10v11h-2.5" />
    </>
  ),
  download: (
    <>
      <path d="M12 4v11M7.5 10.5 12 15l4.5-4.5" />
      <path d="M5 19.5h14" />
    </>
  ),
  plus: <path d="M12 5v14M5 12h14" />,
  history: (
    <>
      <path d="M4 12a8 8 0 1 0 2.4-5.7L4 8.5" />
      <path d="M4 4.5v4h4M12 8v4.5l3 1.8" />
    </>
  ),
  paperclip: (
    <path d="m7 12.5 5.7-5.7a3 3 0 0 1 4.3 4.3l-6.8 6.8a4.5 4.5 0 0 1-6.4-6.4l6.6-6.6" />
  ),
  file: (
    <>
      <path d="M7 3.5h6.5L18 8v12.5H7V3.5Z" />
      <path d="M13.5 3.5V8H18" />
    </>
  ),
  image: (
    <>
      <rect x="3.5" y="5" width="17" height="14" rx="2.5" />
      <circle cx="9" cy="10" r="1.4" />
      <path d="m5 17 4.5-4.5 3 3 2.5-2.5L19 17" />
    </>
  ),
  spark: (
    <>
      <path d="M12 3.5c.7 4.8 3.3 7.4 8.1 8.1-4.8.7-7.4 3.3-8.1 8.1-.7-4.8-3.3-7.4-8.1-8.1 4.8-.7 7.4-3.3 8.1-8.1Z" />
    </>
  ),
  globe: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="M3.8 12h16.4M12 3.5c2.4 2.3 3.6 5.1 3.6 8.5s-1.2 6.2-3.6 8.5c-2.4-2.3-3.6-5.1-3.6-8.5S9.6 5.8 12 3.5Z" />
    </>
  ),
};

export function Icon({
  name,
  className = "h-5 w-5",
  strokeWidth = 1.7,
}: {
  name: IconName;
  className?: string;
  strokeWidth?: number;
}) {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={strokeWidth}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
    >
      {paths[name]}
    </svg>
  );
}
