import * as log from "@tauri-apps/plugin-log";

import { useEffect, useMemo, useState } from "react";

import { Button, Group, Stack } from "@mantine/core";
import { type ContextModalProps, modals } from "@mantine/modals";

import { getKnownTags, setDemoTags } from "@/api";
import {
  TagSelector,
  type TagSelectorTag,
  type TagsState,
} from "@/components/TagSelector";
import type { Demo } from "@/demo";
import { type DemoFailure, DemoFailures, runForEach } from "./DemoFailures";

export async function openTagMultipleDemosModal(
  demos: Demo[],
  onConfirm: () => void
) {
  modals.openContextModal({
    modal: "tag_multiple_demos",
    title: `Tag ${demos.length} demos`,
    centered: true,
    innerProps: {
      demos,
      onConfirm,
    },
  });
}

type TagMultipleDemosModalProps = { demos: Demo[]; onConfirm(): void };

export const TagMultipleDemosModal = ({
  context,
  id,
  innerProps: { demos, onConfirm },
}: ContextModalProps<TagMultipleDemosModalProps>) => {
  const [knownTags, setKnownTags] = useState<Set<string>>(new Set());

  useEffect(() => {
    getKnownTags()
      .then((knownTags) => setKnownTags(new Set(knownTags)))
      .catch(log.error);
  }, []);

  const [tagUnion, tagIntersection] = useMemo(
    () =>
      demos.reduce<[Set<string>, Set<string>] | null>((accumulator, demo) => {
        if (accumulator === null) {
          return [new Set(demo.tags), new Set(demo.tags)];
        }

        const [tagUnion, tagIntersection] = accumulator;

        const tagSet = new Set(demo.tags);

        return [
          tagUnion.union(tagSet),
          tagIntersection.intersection(tagSet),
        ] as const;
      }, null),
    [demos]
  ) ?? [new Set(), new Set()];

  const allPossibleTags = useMemo(
    () => knownTags.union(tagUnion),
    [knownTags, tagUnion]
  );

  const initialTagState: TagsState = useMemo(
    () =>
      new Map(
        allPossibleTags.values().map((tag: string) => {
          const tagState =
            tagIntersection.has(tag) || (tagUnion.has(tag) ? undefined : false);

          return [tag, tagState] as TagSelectorTag;
        })
      ),
    [allPossibleTags, tagIntersection, tagUnion]
  );

  const [tagSelectorStateDiff, setTagSelectorStateDiff] = useState<
    Map<string, boolean>
  >(new Map());

  const tagSelectorState = useMemo(
    () =>
      new Map([
        ...initialTagState.entries(),
        ...tagSelectorStateDiff.entries(),
      ]),
    [tagSelectorStateDiff, initialTagState]
  );

  const [saving, setSaving] = useState(false);
  const [failures, setFailures] = useState<DemoFailure[]>([]);

  const handleTag = async () => {
    const applyDiff = (oldTags: string[]) => {
      const tagSet = new Set(oldTags);

      for (const [tag, state] of tagSelectorStateDiff.entries()) {
        if (state === true) {
          tagSet.add(tag);
        } else {
          tagSet.delete(tag);
        }
      }

      return tagSet;
    };

    // Only the demos whose tags change, so that the others' JSON files stay as they are
    const changed = demos.filter((demo) => {
      const newTags = applyDiff(demo.tags);
      return (
        newTags.size !== demo.tags.length ||
        demo.tags.some((tag) => !newTags.has(tag))
      );
    });

    setSaving(true);
    const failures = await runForEach(changed, (demo) =>
      setDemoTags(demo.path, [...applyDiff(demo.tags)])
    );
    // Those that didn't fail have their new tags either way
    onConfirm();

    if (failures.length === 0) {
      context.closeModal(id);
    } else {
      setFailures(failures);
    }
  };

  const handleChange = (tag: string, newState: boolean) => {
    setTagSelectorStateDiff((currentDiff) => {
      return new Map([...currentDiff, [tag, newState]]);
    });
  };

  if (failures.length > 0) {
    return (
      <Stack gap="xs">
        <DemoFailures action="tag" failures={failures} />
        <Group justify="end">
          <Button onClick={() => context.closeModal(id)}>Close</Button>
        </Group>
      </Stack>
    );
  }

  return (
    <Stack gap="xs">
      <TagSelector state={tagSelectorState} onChange={handleChange} />
      <Group gap="xs" justify="end">
        <Button variant="default" onClick={() => context.closeModal(id)}>
          Cancel
        </Button>
        <Button onClick={handleTag} type="submit" loading={saving}>
          Apply
        </Button>
      </Group>
    </Stack>
  );
};
