// Talks to Catbot's server. One place knows the device key, the shape of an error, and that a brick
// may be missing from this copy of the app.

const KEY = "catbot_v2_device_key";
const nativeKey = () => { try { return window.CatbotAndroid?.getDeviceKey?.() || ""; } catch { return ""; } };
let deviceKey = localStorage.getItem(KEY) || nativeKey() || "";
if (deviceKey && !localStorage.getItem(KEY)) localStorage.setItem(KEY, deviceKey);
let onSignedOut = () => {};

export const hasDeviceKey = () => Boolean(deviceKey);
export function setDeviceKey(key) {
  deviceKey = key || "";
  if (key) localStorage.setItem(KEY, key); else localStorage.removeItem(KEY);
  try { window.CatbotAndroid?.saveSession?.(location.origin, deviceKey); } catch { /* web */ }
}
/** Called when the remote door wants a paired device. */
export const whenSignedOut = (fn) => { onSignedOut = fn; };

export class ApiError extends Error {
  constructor(message, status, missing) {
    super(message);
    this.status = status;
    /** The route is not in this copy of Catbot. Not the same as "no such chat", which has words. */
    this.missing = missing;
  }
}

const auth = () => (deviceKey ? { authorization: `Bearer ${deviceKey}` } : {});

/** Why a route is absent: a paired device gets fewer than the home computer. */
export const notHere = () => (deviceKey ? "This works only on the home computer." : "This part of Catbot is not ready yet.");

async function errorOf(res) {
  const raw = (await res.text().catch(() => "")).trim();
  let words = raw;
  try { words = JSON.parse(raw).error || raw; } catch { /* plain text */ }
  const missing = (res.status === 404 && !raw) || res.status === 405;
  if (res.status === 401) onSignedOut();
  return new ApiError(missing ? notHere() : words || `Catbot answered ${res.status}.`, res.status, missing);
}

const opId = () => (crypto?.randomUUID ? crypto.randomUUID() : `${Date.now()}-${Math.random().toString(16).slice(2)}`);

async function call(method, path, body, keepalive = false) {
  let res;
  const dedup = deviceKey && method === "POST" && path === "/rpc/v1/turns" ? { "x-catbot-operation-id": opId() } : {};
  try {
    res = await fetch(path, {
      method,
      keepalive,
      headers: { ...auth(), ...dedup, ...(body === undefined ? {} : { "content-type": "application/json" }) },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError("Catbot does not answer. Is it still open?", 0, false);
  }
  if (!res.ok) throw await errorOf(res);
  const raw = await res.text();
  return raw ? JSON.parse(raw) : {};
}

export const get = (path) => call("GET", path);
export const post = (path, body = {}) => call("POST", path, body);
export const put = (path, body = {}) => call("PUT", path, body);
/** A write that still goes out when the page closes under it. */
export const putLast = (path, body) => call("PUT", path, body, true);
export const patch = (path, body = {}) => call("PATCH", path, body);
export const del = (path) => call("DELETE", path);
export const id = encodeURIComponent;

export const streamUrl = () => (deviceKey ? `/stream/v1/events?k=${id(deviceKey)}` : "/stream/v1/events");

export const MAX_UPLOAD = 100 * 1024 * 1024;

/** Sends a file. `onProgress` gets 0 to 1. The answer has `promise` and `cancel`. */
export function upload(file, name, onProgress) {
  const xhr = new XMLHttpRequest();
  const promise = new Promise((ok, no) => {
    if (file.size > MAX_UPLOAD) return no(new ApiError(`${name} is bigger than 100 MB, the most a chat takes.`, 413, false));
    xhr.open("POST", "/rpc/v1/assets/upload");
    // A header holds plain letters only, so the name goes percent-encoded.
    xhr.setRequestHeader("x-file-name", id(name));
    xhr.setRequestHeader("content-type", file.type || "application/octet-stream");
    for (const [k, v] of Object.entries(auth())) xhr.setRequestHeader(k, v);
    xhr.upload.onprogress = (e) => { if (e.lengthComputable) onProgress?.(e.loaded / e.total); };
    xhr.onload = async () => {
      if (xhr.status >= 200 && xhr.status < 300) {
        try { return ok(JSON.parse(xhr.responseText).asset); } catch { return no(new ApiError("Catbot did not keep the file.", 500, false)); }
      }
      no(await errorOf({ status: xhr.status, text: async () => xhr.responseText }));
    };
    xhr.onerror = () => no(new ApiError("The file did not arrive. Try again.", 0, false));
    xhr.onabort = () => no(new ApiError("Cancelled", 0, false));
    xhr.send(file);
  });
  return { promise, cancel: () => xhr.abort() };
}

const blobs = new Map();
/** An address that shows an asset. A paired device sends its key in a header, which a picture's address cannot, so it is fetched first. */
export async function assetUrl(assetId) {
  const path = `/rpc/v1/assets/${id(assetId)}/blob`;
  if (!deviceKey) return path;
  if (!blobs.has(assetId)) {
    blobs.set(assetId, fetch(path, { headers: auth() }).then(async (r) => {
      if (!r.ok) throw await errorOf(r);
      return URL.createObjectURL(await r.blob());
    }));
    blobs.get(assetId).catch(() => blobs.delete(assetId));
  }
  return blobs.get(assetId);
}

/** An address that shows a vault picture. A paired device fetches with its bearer header first. */
export async function notesFileUrl(bank, path) {
  const url = `/rpc/v1/notes/file?bank=${id(bank)}&path=${id(path)}`;
  if (!deviceKey) return url;
  const res = await fetch(url, { headers: auth() });
  if (!res.ok) throw await errorOf(res);
  return URL.createObjectURL(await res.blob());
}

/** An address that shows a rendered PDF page PNG. Fetches with bearer auth on paired devices. */
export async function pdfPageUrl(assetId, page) {
  const key = `pdf:${assetId}:${page}`;
  const path = `/rpc/v1/pdfs/${id(assetId)}/page/${page}`;
  if (!deviceKey) return path;
  if (!blobs.has(key)) {
    blobs.set(key, fetch(path, { headers: auth() }).then(async (r) => {
      if (!r.ok) throw await errorOf(r);
      return URL.createObjectURL(await r.blob());
    }));
    blobs.get(key).catch(() => blobs.delete(key));
  }
  return blobs.get(key);
}

export async function assetText(assetId, limit = 200000) {
  const res = await fetch(`/rpc/v1/assets/${id(assetId)}/blob`, { headers: auth() });
  if (!res.ok) throw await errorOf(res);
  return (await res.text()).slice(0, limit);
}
