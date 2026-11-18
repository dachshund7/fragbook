import * as log from "@tauri-apps/plugin-log";

import { useEffect, useMemo, useState } from "react";

import { Button, Group, Stack } from "@mantine/core";
import { type ContextModalProps, modals } from "@mantine/modals";

import { getKnownTags, setDemoTags } from "@/api";
import { AsyncButton } from "@/components";
import {
  TagSelector,
  type TagSelectorTag,
  type TagsState,
} from "@/components/TagSelector";
import type { Demo } from "@/demo";
import { DemoFailures, useRunForEach } from "./DemoFailures";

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

  const close = () => context.closeModal(id);
  const { failures, run } = useRunForEach(onConfirm, close);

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
    const changed = demos.flatMap((demo) => {
      // As sets: a JSON file edited by hand can list a tag twice
      const oldTags = new Set(demo.tags);
      const newTags = applyDiff(demo.tags);
      const unchanged =
        newTags.size === oldTags.size &&
        [...oldTags].every((tag) => newTags.has(tag));

      return unchanged ? [] : [{ ...demo, newTags: [...newTags] }];
    });

    await run(changed, (demo) => setDemoTags(demo.path, demo.newTags));
  };

  const handleChange = (tag: string, newState: boolean) => {
    setTagSelectorStateDiff((currentDiff) => {
      return new Map([...currentDiff, [tag, newState]]);
    });
  };

  if (failures.length > 0) {
    return <DemoFailures action="tag" failures={failures} onClose={close} />;
  }

  return (
    <Stack gap="xs">
      <TagSelector state={tagSelectorState} onChange={handleChange} />
      <Group gap="xs" justify="end">
        <Button variant="default" onClick={close}>
          Cancel
        </Button>
        <AsyncButton onClick={handleTag} type="submit">
          Apply
        </AsyncButton>
      </Group>
    </Stack>
  );
};
