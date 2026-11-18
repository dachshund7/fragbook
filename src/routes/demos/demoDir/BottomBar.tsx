import * as log from "@tauri-apps/plugin-log";

import { useContext, useEffect, useState } from "react";

import { Button, Text } from "@mantine/core";
import { useDebouncedValue } from "@mantine/hooks";
import { IconChecks, IconTag, IconTrash, IconX } from "@tabler/icons-react";

import {
  getBackgroundAnalysisStatus,
  onBackgroundAnalysisProgress,
} from "@/api";
import type { BackgroundAnalysisProgress } from "@/demo";
import useStore from "@/hooks/useStore";
import { RconContext } from "@/RconContext";
import { formatFileSize } from "@/util";

import classes from "./BottomBar.module.css";

export type Props = {
  totalDemoCount: number;
  totalFileSize: number;
  selectedDemoCount: number;
  selectedFileSize: number;
  selectionMode: boolean;
  allVisibleSelected: boolean;
  handleSelectAll(): void;
  handleDeselectAll(): void;
  handleDeleteSelected(): void;
  handleTagSelected(): void;
};

/**
 * How long demos must be left before the progress shows. Checking the demos of a folder that
 * was analysed before takes a moment, which would only flash the progress.
 */
const PROGRESS_DELAY_MS = 1000;

/** How many demos background analysis has left, or that it's paused */
function AnalysisProgress() {
  const [enabled] = useStore("backgroundAnalysis");
  const rconState = useContext(RconContext);
  const [progress, setProgress] = useState<BackgroundAnalysisProgress>({
    left: 0,
    paused: false,
  });

  useEffect(() => {
    let mounted = true;
    let eventReceived = false;

    const unlisten = onBackgroundAnalysisProgress((progress) => {
      eventReceived = true;
      setProgress(progress);
    });

    // The status covers what happened before the bar was shown. It's fetched once subscribed,
    // so that no change falls in between. An event that arrives first is at least as recent.
    unlisten
      .then(() => getBackgroundAnalysisStatus())
      .then((status) => {
        if (mounted && !eventReceived) {
          setProgress(status);
        }
      })
      .catch((error) =>
        log.error(`Could not get the background analysis status: ${error}`)
      );

    return () => {
      mounted = false;
      // A failure to subscribe was logged above
      unlisten.then((unlisten) => unlisten()).catch(() => {});
    };
  }, []);

  const busy = enabled && progress.left > 0;
  const [busyForAWhile] = useDebouncedValue(busy, PROGRESS_DELAY_MS);

  // Analysis is also paused until the first ping over RCON answers, which doesn't mean that TF2
  // is running
  const waitingForRcon = progress.paused && rconState.status === "unknown";

  if (!busy || !busyForAWhile || waitingForRcon) {
    return null;
  }

  return (
    <Text inline ml="sm" c="dimmed">
      {progress.paused
        ? "Analysis paused while TF2 is running"
        : `Analysing demos: ${progress.left} left`}
    </Text>
  );
}

export default function BottomBar({
  totalDemoCount,
  totalFileSize,
  selectedDemoCount,
  selectedFileSize,
  selectionMode,
  allVisibleSelected,
  handleSelectAll,
  handleDeselectAll,
  handleDeleteSelected,
  handleTagSelected,
}: Props) {
  return (
    <div className={classes.root} data-selection-mode={selectionMode}>
      <Text inline ml="sm">
        {totalDemoCount} Demos ({formatFileSize(totalFileSize)})
      </Text>
      <AnalysisProgress />
      {(selectionMode || totalDemoCount > 0) && (
        <>
          {selectionMode && (
            <Text inline ml="sm">
              {selectedDemoCount} Selected ({formatFileSize(selectedFileSize)})
            </Text>
          )}
          <div style={{ flexGrow: 1 }} />
          <Button
            variant="subtle"
            radius={0}
            color="inherit"
            size="md"
            leftSection={<IconChecks />}
            onClick={allVisibleSelected ? handleDeselectAll : handleSelectAll}
          >
            {allVisibleSelected ? "Deselect all" : "Select all"}
          </Button>
          {selectionMode && (
            <>
              <Button
                variant="subtle"
                radius={0}
                color="inherit"
                size="md"
                leftSection={<IconTag />}
                onClick={handleTagSelected}
              >
                Tags
              </Button>
              <Button
                variant="subtle"
                radius={0}
                color="inherit"
                size="md"
                leftSection={<IconTrash />}
                onClick={handleDeleteSelected}
              >
                Delete selected
              </Button>
              <Button
                variant="subtle"
                radius={0}
                color="inherit"
                size="md"
                leftSection={<IconX />}
                onClick={handleDeselectAll}
              >
                Cancel
              </Button>
            </>
          )}
        </>
      )}
    </div>
  );
}
