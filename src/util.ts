function plural_s(value: number, text: string) {
  return `${value} ${text}${value === 1 ? "" : "s"}`;
}

export function formatDuration(total_seconds: number): string {
  const seconds = Math.floor(total_seconds % 60);
  const minutes = Math.floor(total_seconds / 60) % 60;
  const hours = Math.floor(total_seconds / 3600);

  const seconds_str = plural_s(seconds, "second");
  if (total_seconds < 60) {
    return seconds_str;
  }

  const minutes_str = plural_s(minutes, "minute");
  if (total_seconds < 3600) {
    return minutes_str;
  }

  const hours_str = plural_s(hours, "hour");
  return `${hours_str}, ${minutes_str}`;
}

export function formatFileSize(bytes: number): string {
  const units = ["B", "kB", "MB", "GB", "TB"];
  let size = bytes;
  let i = 0;
  while (size >= 1000 && i < units.length - 1) {
    size /= 1000;
    i += 1;
  }
  return `${size.toFixed(1)} ${units[i]}`;
}

/// `drop(key)` returns a function that returns its argument,
/// but without the key `key`. Useful as an argument to `useState` setters.
export function drop<V>(key: string) {
  return ({ [key]: _key, ...rest }: Record<string, V>): Record<string, V> =>
    rest;
}

/**
 * Encodes a filesystem path for a route parameter, as base64url of its UTF-8 bytes. `btoa` alone
 * throws on characters above U+00FF, and the `/` of standard base64 would split the parameter.
 */
function encodePathParam(path: string): string {
  const binary = Array.from(new TextEncoder().encode(path), (byte) =>
    String.fromCharCode(byte)
  ).join("");

  return btoa(binary)
    .replaceAll("+", "-")
    .replaceAll("/", "_")
    .replace(/=+$/, "");
}

/** The URL of the details view of the demo at `path` */
export function demoDetailsUrl(path: string): string {
  return `/demos/show/${encodePathParam(path)}`;
}

/** The URL of the list of the demos in the folder at `path` */
export function demoDirUrl(path: string): string {
  return `/demos/dir/${encodePathParam(path)}`;
}

/** Decodes a route parameter made by `demoDetailsUrl` or `demoDirUrl` */
export function decodePathParam(param: string): string {
  // `atob` accepts base64 without its padding
  const binary = atob(param.replaceAll("-", "+").replaceAll("_", "/"));

  return new TextDecoder().decode(
    Uint8Array.from(binary, (char) => char.charCodeAt(0))
  );
}
