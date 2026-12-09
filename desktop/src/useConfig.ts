import { useCallback, useEffect, useState } from "react";
import { api } from "./bridge";
import { errorMessage, ignoredFailure } from "./bridgeError";
import type { Config } from "./types";

// Reads the settings once they are wanted; the caller remounts per connection.
export function useConfig(wanted: boolean, online: boolean) {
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
        if (!disposed && !ignoredFailure(failure))
          setError(errorMessage(failure));
      },
    );
    return () => {
      disposed = true;
    };
  }, [wanted, config, online, attempt]);
  const retry = useCallback(() => {
    setError("");
    setAttempt((value) => value + 1);
  }, []);
  return { config, setConfig, error, retry };
}
