import { path } from "@tauri-apps/api";

import { Button, Group, Stack, TextInput } from "@mantine/core";
import { useForm } from "@mantine/form";
import { type ContextModalProps, modals } from "@mantine/modals";

import { renameDemo } from "@/api";
import type { Demo } from "@/demo";

export async function openRenameDemoModal(
  demo: Demo,
  onRenamed: (newPath: string) => void
) {
  const parentDirectory = await path.dirname(demo.path);

  modals.openContextModal({
    modal: "rename_demo",
    title: `Rename ${demo.name}`,
    centered: true,
    innerProps: {
      oldName: demo.name,
      async rename(newName: string) {
        const newPath = await path.join(parentDirectory, `${newName}.dem`);

        await renameDemo(demo.path, newPath);

        onRenamed(newPath);
      },
    },
  });
}

type RenameDemoModalProps = {
  oldName: string;
  rename(newName: string): Promise<void>;
};

export const RenameDemoModal = ({
  context,
  id,
  innerProps: { oldName, rename },
}: ContextModalProps<RenameDemoModalProps>) => {
  const form = useForm<{ name: string }>({
    initialValues: {
      name: oldName,
    },
    validate: {
      name(value) {
        if (value.length === 0) {
          return "This cannot be empty";
        }
        // A separator would move the demo to another folder
        if (/[/\\]/.test(value)) {
          return "The name can't contain / or \\";
        }
        return null;
      },
    },
    validateInputOnBlur: true,
  });

  return (
    <form
      onSubmit={form.onSubmit(async ({ name }) => {
        try {
          await rename(name);
          context.closeModal(id);
        } catch (error) {
          // Such as another demo with that name: `invoke` rejects with the backend's message
          form.setFieldError("name", String(error));
        }
      })}
    >
      <Stack gap="xs">
        <TextInput
          label="Demo name"
          placeholder="Demo name"
          data-autofocus
          {...form.getInputProps("name")}
        />
        <Group gap="xs" justify="end">
          <Button variant="default" onClick={() => context.closeModal(id)}>
            Cancel
          </Button>
          <Button type="submit" loading={form.submitting}>
            Confirm
          </Button>
        </Group>
      </Stack>
    </form>
  );
};
