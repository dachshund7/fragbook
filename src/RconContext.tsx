import * as log from "@tauri-apps/plugin-log";

import {
  createContext,
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";

import { useDebouncedValue, useInterval } from "@mantine/hooks";

import { sendRconCommand, setBackgroundAnalysisPaused } from "./api";
import useStore from "./hooks/useStore";

export type RconState =
  | { status: "connected" }
  | { status: "connection error"; reason: string }
  | { status: "unknown" };

export const RconContext = createContext<RconState>({ status: "unknown" });

/**
 * Why background analysis is paused, if it is. It pauses while TF2 runs, as far as RCON tells:
 * before the first ping has answered, and from a successful ping until several in a row have
 * failed.
 */
export type AnalysisPause = "waiting for first ping" | "tf2 running" | null;

export const AnalysisPauseContext = createContext<AnalysisPause>(null);

/**
 * How many pings in a row must fail before TF2 counts as closed. A single failure, such as
 * during a map load, would otherwise resume background analysis at the worst moment.
 */
const FAILURES_UNTIL_CLOSED = 3;

export const RconProvider = ({ children }: { children: ReactNode }) => {
  const [rconState, setRconState] = useState<RconState>({ status: "unknown" });
  const [rconPassword, _setRconPassword] = useStore("rconPassword");
  // Not each keystroke of a password typed in the settings, which would each be a failed login.
  // Source bans an address after too many (`sv_rcon_maxfailures`).
  const [pingPassword] = useDebouncedValue(rconPassword, 1000);
  // The password the next ping uses, read as it starts
  const latestPingPassword = useRef(pingPassword);
  // Set while a ping waits for its answer, which can take as long as TF2 takes to load a map. A
  // new ping would only pile up behind it, and could answer first.
  const pinging = useRef(false);

  const [analysisPause, setAnalysisPause] = useState<AnalysisPause>(
    "waiting for first ping"
  );
  // Pings failed in a row. It starts as if TF2 had been closed, so that the first failure before
  // any success resumes analysis.
  const failuresInARow = useRef(FAILURES_UNTIL_CLOSED);

  const updateRconState = useCallback(async () => {
    if (pinging.current) {
      return;
    }
    pinging.current = true;

    const connectionError = (reason: string) => {
      setRconState({ status: "connection error", reason });

      failuresInARow.current += 1;
      if (failuresInARow.current >= FAILURES_UNTIL_CLOSED) {
        setAnalysisPause(null);
      }
    };

    try {
      // A password changed while a ping waited is tried as soon as that ping has answered, rather
      // than at the next interval
      let password: string;
      do {
        password = latestPingPassword.current;

        let error: string | null;
        try {
          const response = await sendRconCommand("echo ping", password);
          error =
            response === "ping \n"
              ? null
              : "Server returned an unexpected response";
        } catch (reason) {
          error = reason as string;
        }

        // The answer for a password that has changed since is dropped, neither shown nor counted:
        // the ping with the new one follows at once
        if (password !== latestPingPassword.current) {
          continue;
        }

        if (error === null) {
          setRconState({ status: "connected" });
          failuresInARow.current = 0;
          setAnalysisPause("tf2 running");
        } else {
          connectionError(error);
        }
      } while (password !== latestPingPassword.current);
    } finally {
      pinging.current = false;
    }
  }, []);

  // The pause as the backend last confirmed it, which is what's shown, so that a call that failed
  // doesn't claim a pause or a resume that never happened. The backend runs these calls in order
  // and answers them in order, so the last answer is its state. A change of reason alone repeats
  // the call, which changes nothing in the backend.
  const [confirmedPause, setConfirmedPause] = useState<AnalysisPause>(null);

  useEffect(() => {
    const paused = analysisPause !== null;

    setBackgroundAnalysisPaused(paused)
      .then(() => setConfirmedPause(analysisPause))
      .catch((error) =>
        log.error(
          `Could not ${paused ? "pause" : "resume"} background analysis: ${error}`
        )
      );
  }, [analysisPause]);

  useInterval(updateRconState, 5000, { autoInvoke: true });

  useEffect(() => {
    latestPingPassword.current = pingPassword;
    updateRconState();
  }, [pingPassword, updateRconState]);

  return (
    <RconContext.Provider value={rconState}>
      <AnalysisPauseContext.Provider value={confirmedPause}>
        {children}
      </AnalysisPauseContext.Provider>
    </RconContext.Provider>
  );
};
