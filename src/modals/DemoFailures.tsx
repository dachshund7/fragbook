import * as log from "@tauri-apps/plugin-log";

import { List, Text } from "@mantine/core";

import type { Demo } from "@/demo";

export type DemoFailure = { demo: Demo; error: string };

/**
 * Runs `action` on all of `demos` at once, and returns those it failed for, with their errors,
 * which it also logs. `invoke` rejects with the backend's error message.
 */
export async function runForEach(
  demos: Demo[],
  action: (demo: Demo) => Promise<unknown>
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

/** The demos that `action` (such as "delete") failed for, and why */
export function DemoFailures({
  action,
  failures,
}: {
  action: string;
  failures: DemoFailure[];
}) {
  return (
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
  );
}
