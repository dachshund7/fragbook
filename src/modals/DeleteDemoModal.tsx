import { useState } from "react";

import { Button, Group, Stack, Text } from "@mantine/core";
import { type ContextModalProps, modals } from "@mantine/modals";

import { deleteDemo } from "@/api";
import type { Demo } from "@/demo";
import useStore from "@/hooks/useStore";

export async function openDeleteDemoModal(demo: Demo, onConfirm: () => void) {
  modals.openContextModal({
    modal: "delete_demo",
    title: `Delete ${demo.name}`,
    centered: true,
    innerProps: {
      demo,
      onConfirm,
    },
  });
}

type DeleteDemoModalProps = { demo: Demo; onConfirm(): void };

export const DeleteDemoModal = ({
  context,
  id,
  innerProps: { demo, onConfirm },
}: ContextModalProps<DeleteDemoModalProps>) => {
  const [skipTrash, _] = useStore("skipTrash");
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const handleDelete = async () => {
    setDeleting(true);
    try {
      await deleteDemo(demo.path, !skipTrash);
    } catch (error) {
      // `invoke` rejects with the backend's error message
      setError(String(error));
      setDeleting(false);
      return;
    }

    context.closeModal(id);
    onConfirm();
  };

  return (
    <Stack gap="xs">
      <div>
        You are about to delete the demo &quot;{demo.name}&quot;. Are you sure?
      </div>
      {error !== null && (
        <Text c="red" size="sm">
          Could not delete the demo: {error}
        </Text>
      )}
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
