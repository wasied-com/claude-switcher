// Notification to the Iris hub (source `claude-switcher`). Best effort: a failure never blocks a request.
import type { Env } from "./env";

export interface IrisEvent {
  key: string;
  subject: string;
  severity: "info" | "action" | "critical";
  audible?: boolean;
  title: string;
  body: string;
}

export async function notifyIris(env: Env, event: IrisEvent): Promise<void> {
  if (!env.IRIS_TOKEN) return;
  try {
    await fetch(`${env.IRIS_URL ?? "https://iris.wasied.net"}/v1/events`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${env.IRIS_TOKEN}`,
        "content-type": "application/json",
        // Cloudflare refuses requests without a client name (error 1010).
        "user-agent": "claude-switcher-api/1",
      },
      body: JSON.stringify({ ...event, at: Math.floor(Date.now() / 1000) }),
    });
  } catch {
    // Iris unreachable: the device is enrolled anyway.
  }
}
