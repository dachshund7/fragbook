import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import type {
  BackgroundAnalysisProgress,
  Demo,
  DemoEvent,
  DemoFilter,
  GameSummary,
  SortKey,
} from "./demo";

export async function getDemosInDirectory(
  dirPath: string,
  sortKey: SortKey,
  reverse: boolean,
  filters: DemoFilter[]
) {
  return invoke<Demo[]>("get_demos_in_directory", {
    dirPath,
    sortKey,
    reverse,
    filters,
  });
}

export async function setDemoEvents(demoPath: string, newEvents: DemoEvent[]) {
  return invoke<void>("set_demo_events", {
    demoPath,
    newEvents,
  });
}

export async function setDemoTags(demoPath: string, newTags: string[]) {
  return invoke<void>("set_demo_tags", {
    demoPath,
    newTags,
  });
}

export async function deleteDemo(demoPath: string, trash: boolean) {
  return invoke<void>("delete_demo", {
    demoPath,
    trash,
  });
}

export async function renameDemo(demoPath: string, newPath: string) {
  return invoke<void>("rename_demo", {
    demoPath,
    newPath,
  });
}

export async function getDemo(demoPath: string) {
  return invoke<Demo>("get_demo", {
    demoPath,
  });
}

export async function getDemoDetails(demoPath: string) {
  return invoke<GameSummary>("get_demo_details", {
    demoPath,
  });
}

export async function getKnownEvents() {
  return invoke<string[]>("get_known_events");
}

export async function getKnownDemoNames() {
  return invoke<string[]>("get_known_demo_names");
}

export async function getKnownMaps() {
  return invoke<string[]>("get_known_maps");
}

export async function getKnownPlayers() {
  return invoke<string[]>("get_known_players");
}

export async function getKnownTags() {
  return invoke<string[]>("get_known_tags");
}

export async function getTf2Dir() {
  return invoke<string>("get_tf2_dir");
}

export async function sendRconCommand(command: string, password: string) {
  return invoke<string>("send_rcon_command", { command, password });
}

export async function setBackgroundAnalysisEnabled(enabled: boolean) {
  return invoke<void>("set_background_analysis_enabled", { enabled });
}

export async function setBackgroundAnalysisPaused(paused: boolean) {
  return invoke<void>("set_background_analysis_paused", { paused });
}

export async function getBackgroundAnalysisStatus() {
  return invoke<BackgroundAnalysisProgress>("get_background_analysis_status");
}

/** Calls `handler` whenever the progress of background analysis changes */
export async function onBackgroundAnalysisProgress(
  handler: (progress: BackgroundAnalysisProgress) => void
): Promise<UnlistenFn> {
  return listen<BackgroundAnalysisProgress>(
    "background-analysis-progress",
    (event) => handler(event.payload)
  );
}

export async function getFileArgument() {
  return invoke<string | null>("get_file_argument");
}
