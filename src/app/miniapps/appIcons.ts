/** The icons a published app can use in Loors navigation. */

import { Activity, BookOpen, CalendarDays, Folder, Globe, Heart, MessageSquare, PanelsTopLeft, Table2, Wrench } from "lucide-react";

export const appIcons = { panels: PanelsTopLeft, chat: MessageSquare, book: BookOpen, globe: Globe, calendar: CalendarDays, activity: Activity, folder: Folder, table: Table2, tools: Wrench, heart: Heart };
export type AppIconName = keyof typeof appIcons;

export function readAppIcon(value: unknown): AppIconName {
  return typeof value === "string" && Object.prototype.hasOwnProperty.call(appIcons, value) ? value as AppIconName : "panels";
}
