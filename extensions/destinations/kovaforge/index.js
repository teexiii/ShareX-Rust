/**
 * KovaForge Docs uploader (NSH 0.11 Destination Extension).
 *
 * POST {serverUrl}/docs/api/upload?filename=<name> with a bearer token and the raw file as the body.
 * The token must never appear in anything this extension returns: not in errors and not in `response`.
 */
const DEFAULT_SERVER = "https://kovaforge.org";
const SEALED = "<stored securely>";
const MAX_SERVER_MESSAGE = 300;

function text(value) {
  return typeof value === "string" && value !== SEALED ? value.trim() : "";
}

function redact(message, token) {
  return token ? message.split(token).join("[redacted]") : message;
}

function isHttpUrl(value) {
  return /^https?:\/\/[^\s\/?#]+([\/?#][^\s]*)?$/i.test(value);
}

function serverMessage(body) {
  try {
    const message = JSON.parse(body).error;
    return typeof message === "string" ? message.replace(/\s+/g, " ").trim() : "";
  } catch {
    return "";
  }
}

function httpError(status, body, token) {
  let message;
  if (status === 401 || status === 403) {
    message = `KovaForge rejected the upload token (HTTP ${status}). Create a new token on kovaforge.org/docs.`;
  } else if (status === 413) {
    message = "KovaForge rejected the file because it is larger than 25 MB (HTTP 413).";
  } else if (status === 429) {
    message = "KovaForge limits uploads per hour. Try again later (HTTP 429).";
  } else {
    message = `KovaForge upload failed (HTTP ${status}).`;
  }
  // Redact before cutting, so that a cut can never leave part of the token behind.
  const detail = redact(serverMessage(body), token).slice(0, MAX_SERVER_MESSAGE);
  return detail ? `${message} ${detail}` : message;
}

export default function activate(host) {
  return host.registerDestination({
    id: "com.getsharex.dest.kovaforge",
    name: "KovaForge",
    description: "Share files, images and text on KovaForge Docs.",
    categories: ["file", "image", "text"],
    fields: [
      {
        key: "serverUrl",
        label: "Server URL",
        kind: "text",
        defaultValue: DEFAULT_SERVER,
        required: true,
        placeholder: DEFAULT_SERVER,
      },
      {
        key: "apiToken",
        label: "Upload token",
        kind: "secret",
        required: true,
        placeholder: "kfd_...",
      },
    ],
    async upload(ctx) {
      const token = text(ctx.secrets.apiToken) || text(ctx.settings.apiToken);
      const server = (text(ctx.settings.serverUrl) || DEFAULT_SERVER).replace(/\/+$/, "");

      if (!token) {
        return { ok: false, error: "KovaForge upload token is required." };
      }
      if (!isHttpUrl(server) || /[?#]/.test(server)) {
        return { ok: false, error: "KovaForge server URL must be a valid http:// or https:// URL." };
      }

      try {
        const name = ctx.file.fileName.split(/[\/\\]/).pop() || "upload";
        const resp = await host.http.uploadFile({
          url: `${server}/docs/api/upload?filename=${encodeURIComponent(name)}`,
          method: "POST",
          headers: { Authorization: `Bearer ${token}`, Accept: "application/json" },
          fileHandleId: ctx.file.id,
        });

        if (resp.status !== 201 && resp.status !== 200) {
          return { ok: false, error: httpError(resp.status, resp.body, token) };
        }

        let reply;
        try {
          reply = JSON.parse(resp.body);
        } catch {
          return { ok: false, error: "KovaForge returned malformed JSON after the upload." };
        }

        const url = reply && typeof reply.url === "string" ? reply.url.trim() : "";
        if (!isHttpUrl(url) || url.includes(token)) {
          return { ok: false, error: "KovaForge upload succeeded but the reply did not contain a valid link." };
        }

        return { ok: true, url };
      } catch (err) {
        // The host's report repeats the request and a stack trace; its first part says what went wrong.
        const report = err && err.message ? String(err.message) : String(err);
        const message = report.split("\n\nRequest URL:")[0].replace(/^Error message:\s*/, "");
        return { ok: false, error: redact(`KovaForge upload failed: ${message}`, token) };
      }
    },
  });
}
