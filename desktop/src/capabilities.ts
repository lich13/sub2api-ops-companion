export type NegotiatedCapabilities = {
  readonly key_quota_fast_read: boolean;
  readonly operation_long_poll: boolean;
  readonly settlement: boolean;
};

const defaultCapabilities: NegotiatedCapabilities = Object.freeze({
  key_quota_fast_read: false,
  operation_long_poll: false,
  settlement: false,
});

let boundKey = "";
let current: NegotiatedCapabilities = defaultCapabilities;

export function serverCapabilities(): NegotiatedCapabilities {
  return current;
}

export function bindServerCapabilities(connectionKey: string) {
  if (boundKey === connectionKey) return;
  boundKey = connectionKey;
  current = defaultCapabilities;
}

export function syncServerCapabilities(
  connectionKey: string,
  connected: boolean,
  keyQuotaFastRead?: boolean,
  operationLongPoll?: boolean,
  settlement?: boolean,
): void {
  if (!connected || !connectionKey) {
    boundKey = connectionKey;
    current = defaultCapabilities;
    return;
  }
  boundKey = connectionKey;
  const nextFast = keyQuotaFastRead === true;
  const nextLongPoll = operationLongPoll === true;
  const nextSettlement = settlement === true;
  if (
    current.key_quota_fast_read !== nextFast ||
    current.operation_long_poll !== nextLongPoll ||
    current.settlement !== nextSettlement
  ) {
    current = {
      key_quota_fast_read: nextFast,
      operation_long_poll: nextLongPoll,
      settlement: nextSettlement,
    };
  }
}
