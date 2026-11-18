import { useState } from "react";

import { Button, Group, Stack, Text } from "@mantine/core";
import { type ContextModalProps, modals } from "@mantine/modals";

import { deleteDemo } from "@/api";
import { AsyncButton } from "@/components";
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
  const [error, setError] = useState<string | null>(null);

  const handleDelete = async () => {
    try {
      await deleteDemo(demo.path, !skipTrash);
    } catch (error) {
      // `invoke` rejects with the backend's error message
      setError(String(error));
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
        <AsyncButton onClick={handleDelete} color="red">
          {skipTrash ? "Delete permanently" : "Move to trash"}
        </AsyncButton>
      </Group>
    </Stack>
  );
};
