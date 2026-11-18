import { useState } from "react";

import { Button, Group, Stack } from "@mantine/core";
import { type ContextModalProps, modals } from "@mantine/modals";

import { deleteDemo } from "@/api";
import type { Demo } from "@/demo";
import useStore from "@/hooks/useStore";
import { type DemoFailure, DemoFailures, runForEach } from "./DemoFailures";

export async function openDeleteMultipleDemosModal(
  demos: Demo[],
  onConfirm: () => void
) {
  modals.openContextModal({
    modal: "delete_multiple_demos",
    title: `Delete ${demos.length} demos`,
    centered: true,
    innerProps: {
      demos,
      onConfirm,
    },
  });
}

type DeleteMultipleDemosModalProps = { demos: Demo[]; onConfirm(): void };

export const DeleteMultipleDemosModal = ({
  context,
  id,
  innerProps: { demos, onConfirm },
}: ContextModalProps<DeleteMultipleDemosModalProps>) => {
  const [skipTrash, _] = useStore("skipTrash");
  const [deleting, setDeleting] = useState(false);
  const [failures, setFailures] = useState<DemoFailure[]>([]);

  const handleDelete = async () => {
    setDeleting(true);
    const failures = await runForEach(demos, (demo) =>
      deleteDemo(demo.path, !skipTrash)
    );
    // Those that didn't fail are gone either way
    onConfirm();

    if (failures.length === 0) {
      context.closeModal(id);
    } else {
      setFailures(failures);
    }
  };

  if (failures.length > 0) {
    return (
      <Stack gap="xs">
        <DemoFailures action="delete" failures={failures} />
        <Group justify="end">
          <Button onClick={() => context.closeModal(id)}>Close</Button>
        </Group>
      </Stack>
    );
  }

  return (
    <Stack gap="xs">
      <div>You are about to delete {demos.length} demos. Are you sure?</div>
      <Group gap="xs" justify="end">
        <Button variant="default" onClick={() => context.closeModal(id)}>
          Cancel
        </Button>
        <Button onClick={handleDelete} color="red" loading={deleting}>
          {skipTrash ? "Delete permanently" : "Move to trash"}
        </Button>
      </Group>
    </Stack>
  );
};
