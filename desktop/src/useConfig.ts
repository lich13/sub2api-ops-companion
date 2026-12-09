import { useCallback, useEffect, useState } from "react";
import { api } from "./bridge";
import { errorMessage } from "./bridgeError";
import type { Config } from "./types";

export function useConfig(
  wanted: boolean,
  online: boolean,
  connectionKey: string,
) {
  const [config, setConfig] = useState<Config | null>(null);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (!online || !wanted || config) return;
    let disposed = false;
    void api<Config>("GET", "/config").then(
      (value) => {
        if (disposed) return;
        setError("");
        setConfig(value);
      },
      (failure) => {
        if (!disposed) setError(errorMessage(failure));
      },
    );
    return () => {
      disposed = true;
    };
  }, [wanted, config, online, connectionKey, attempt]);
  const retry = useCallback(() => {
    setError("");
    setAttempt((value) => value + 1);
  }, []);
  const reset = useCallback(() => {
    setConfig(null);
    setError("");
  }, []);
  return { config, setConfig, error, retry, reset };
}
