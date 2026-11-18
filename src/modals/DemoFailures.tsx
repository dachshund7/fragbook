import * as log from "@tauri-apps/plugin-log";

import { useState } from "react";

import { Button, Group, List, Stack, Text } from "@mantine/core";

import type { Demo } from "@/demo";

export type DemoFailure = { demo: Demo; error: string };

/**
 * Runs `action` on all of `demos` at once, and returns those it failed for, with their errors,
 * which it also logs. `invoke` rejects with the backend's error message.
 */
async function runForEach<D extends Demo>(
  demos: D[],
  action: (demo: D) => Promise<unknown>
): Promise<DemoFailure[]> {
  const failures = await Promise.all(
    demos.map(async (demo): Promise<DemoFailure | null> => {
      try {
        await action(demo);
        return null;
      } catch (error) {
        log.error(`${demo.path}: ${error}`);
        return { demo, error: String(error) };
      }
    })
  );

  return failures.filter((failure) => failure !== null);
}

/**
 * For a modal that acts on several demos: `run` acts on all of them, calls `onConfirm`, since
 * those it didn't fail for have changed either way, then closes the modal, or keeps it open with
 * the `failures` to show.
 */
export function useRunForEach(onConfirm: () => void, close: () => void) {
  const [failures, setFailures] = useState<DemoFailure[]>([]);

  const run = async <D extends Demo>(
    demos: D[],
    action: (demo: D) => Promise<unknown>
  ) => {
    const failures = await runForEach(demos, action);
    onConfirm();

    if (failures.length === 0) {
      close();
    } else {
      setFailures(failures);
    }
  };

  return { failures, run };
}

/** The demos that `action` (such as "delete") failed for and why, with a button to close */
export function DemoFailures({
  action,
  failures,
  onClose,
}: {
  action: string;
  failures: DemoFailure[];
  onClose(): void;
}) {
  return (
    <Stack gap="xs">
      <div>
        <Text c="red" size="sm">
          Could not {action}{" "}
          {failures.length === 1 ? "1 demo" : `${failures.length} demos`}:
        </Text>
        <List size="sm">
          {failures.map(({ demo, error }) => (
            <List.Item key={demo.path}>
              {demo.name}: {error}
            </List.Item>
          ))}
        </List>
      </div>
      <Group justify="end">
        <Button onClick={onClose}>Close</Button>
      </Group>
    </Stack>
  );
}
