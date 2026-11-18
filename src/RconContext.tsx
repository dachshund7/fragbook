import * as log from "@tauri-apps/plugin-log";

import {
  createContext,
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";

import { useInterval } from "@mantine/hooks";

import { sendRconCommand, setBackgroundAnalysisPaused } from "./api";
import useStore from "./hooks/useStore";

export type RconState =
  | { status: "connected" }
  | { status: "connection error"; reason: string }
  | { status: "unknown" };

export const RconContext = createContext<RconState>({ status: "unknown" });

/**
 * How many pings in a row must fail before TF2 counts as closed. A single failure, such as
 * during a map load, would otherwise resume background analysis at the worst moment.
 */
const FAILURES_UNTIL_CLOSED = 3;

export const RconProvider = ({ children }: { children: ReactNode }) => {
  const [rconState, setRconState] = useState<RconState>({ status: "unknown" });
  const [rconPassword, _setRconPassword] = useStore("rconPassword");

  // Background analysis pauses while TF2 runs, as far as RCON tells: before the first ping has
  // answered, and from a successful ping until several in a row have failed.
  const [analysisPaused, setAnalysisPaused] = useState(true);
  // Failed pings since the last successful one, or null before any succeeded
  const failuresSinceConnected = useRef<number | null>(null);

  const updateRconState = useCallback(async () => {
    const connectionError = (reason: string) => {
      setRconState({ status: "connection error", reason });

      if (failuresSinceConnected.current !== null) {
        failuresSinceConnected.current += 1;
      }
      if (
        failuresSinceConnected.current === null ||
        failuresSinceConnected.current >= FAILURES_UNTIL_CLOSED
      ) {
        setAnalysisPaused(false);
      }
    };

    try {
      const response = await sendRconCommand("echo ping", rconPassword);

      if (response === "ping \n") {
        setRconState({ status: "connected" });
        failuresSinceConnected.current = 0;
        setAnalysisPaused(true);
      } else {
        connectionError("Server returned an unexpected response");
      }
    } catch (error) {
      connectionError(error as string);
    }
  }, [rconPassword]);

  useEffect(() => {
    setBackgroundAnalysisPaused(analysisPaused).catch((error) =>
      log.error(`Could not pause background analysis: ${error}`)
    );
  }, [analysisPaused]);

  useInterval(updateRconState, 5000, { autoInvoke: true });

  useEffect(() => {
    updateRconState();
  }, [updateRconState]);

  return (
    <RconContext.Provider value={rconState}>{children}</RconContext.Provider>
  );
};
