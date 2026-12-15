import type { IconName } from "../components/Icon";

export type ViewId = "dialogue" | "settings";

export interface ViewMeta {
  id: ViewId;
  title: string;
  description: string;
  icon: IconName;
}

export const VIEWS: ViewMeta[] = [
  { id: "dialogue", title: "Dialogue", description: "Voice and chat", icon: "dialogue" },
  { id: "settings", title: "Settings", description: "Models, sound, and services", icon: "settings" },
];
