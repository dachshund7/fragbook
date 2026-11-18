import { useState } from "react";

import { Center, Paper, Text } from "@mantine/core";

import type { GameSummary, PlayerSummary } from "@/demo";
import { PlayerDetails } from "./PlayerDetails";
import { PlayerTable } from "./PlayerTable";

import classes from "./PlayerList.module.css";

export type PlayerListProps = {
  gameSummary: GameSummary;
};

export default function PlayerList({ gameSummary }: PlayerListProps) {
  const mainPlayer: PlayerSummary | undefined =
    gameSummary.players.find((p) => p.user_id === gameSummary.local_user_id) ??
    gameSummary.players.at(0);

  const [currentPlayer, setCurrentPlayer] = useState(mainPlayer);

  // Such as a SourceTV demo of an empty server
  if (currentPlayer === undefined) {
    return (
      <Paper radius="md" className={classes.paper} withBorder>
        <Center h="100%">
          <Text c="dimmed">No players in this demo</Text>
        </Center>
      </Paper>
    );
  }

  return (
    <Paper radius="md" className={classes.paper} withBorder>
      <PlayerTable
        gameSummary={gameSummary}
        currentPlayer={currentPlayer}
        setCurrentPlayer={setCurrentPlayer}
      />
      <PlayerDetails gameSummary={gameSummary} player={currentPlayer} />
    </Paper>
  );
}
