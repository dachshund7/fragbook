import { Button, Group, Stack } from "@mantine/core";
import { type ContextModalProps, modals } from "@mantine/modals";

import { deleteDemo } from "@/api";
import { AsyncButton } from "@/components";
import type { Demo } from "@/demo";
import useStore from "@/hooks/useStore";
import { DemoFailures, useRunForEach } from "./DemoFailures";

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
  const close = () => context.closeModal(id);
  const { failures, run } = useRunForEach(onConfirm, close);

  if (failures.length > 0) {
    return <DemoFailures action="delete" failures={failures} onClose={close} />;
  }

  return (
    <Stack gap="xs">
      <div>You are about to delete {demos.length} demos. Are you sure?</div>
      <Group gap="xs" justify="end">
        <Button variant="default" onClick={close}>
          Cancel
        </Button>
        <AsyncButton
          onClick={() =>
            run(demos, (demo) => deleteDemo(demo.path, !skipTrash))
          }
          color="red"
        >
          {skipTrash ? "Delete permanently" : "Move to trash"}
        </AsyncButton>
      </Group>
    </Stack>
  );
};
