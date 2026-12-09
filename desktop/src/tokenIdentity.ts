// Apart from accountCreation so that reauthorizing does not load the creation catalog.
type RecordValue = Record<string, unknown>;
export function tokenIdentity(
  platform: string,
  token: RecordValue,
  fallbackRefresh?: string,
) {
  const keys = [
    "access_token",
    "refresh_token",
    "id_token",
    "token_type",
    "expires_at",
    "scope",
    "email",
    "email_address",
    "org_uuid",
    "account_uuid",
    "chatgpt_account_id",
    "chatgpt_user_id",
    "organization_id",
    "plan_type",
    "subscription_expires_at",
    "client_id",
    "project_id",
    "oauth_type",
    "tier_id",
    "sub",
    "team_id",
    "subscription_tier",
    "entitlement_status",
  ];
  const credentials = Object.fromEntries(
    keys
      .filter((k) => token[k] != null && token[k] !== "")
      .map((k) => [k, token[k]]),
  );
  if (fallbackRefresh && !credentials.refresh_token)
    credentials.refresh_token = fallbackRefresh;
  if (
    ["gemini", "antigravity"].includes(platform) &&
    credentials.expires_at !== undefined
  )
    credentials.expires_at = String(credentials.expires_at);
  const extra: RecordValue = {};
  if (platform === "gemini" && token.extra && typeof token.extra === "object")
    for (const key of [
      "drive_storage_limit",
      "drive_storage_usage",
      "drive_tier_updated_at",
    ])
      if (Object.prototype.hasOwnProperty.call(token.extra, key))
        extra[key] = (token.extra as RecordValue)[key];
  for (const key of [
    "email",
    "email_address",
    "org_uuid",
    "account_uuid",
    "subscription_tier",
    "entitlement_status",
    "name",
    "privacy_mode",
  ])
    if (token[key]) extra[key] = token[key];
  return { credentials, extra };
}
