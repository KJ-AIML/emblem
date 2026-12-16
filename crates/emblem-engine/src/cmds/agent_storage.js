// Isolated-world storage inspector for `agent.storage` (Phase 2e, test worlds only).
// Reads localStorage, sessionStorage, or IndexedDB database names (never record payloads).
// Returned values are further redacted by `emblem_primitives::redact` in Rust before leaving the
// engine.

async function collectStorage(kind, filterKey) {
  const MAX_ENTRIES = 200;
  const MAX_VAL_CHARS = 512;
  const origin = String(window.location && window.location.origin ? window.location.origin : "");

  if (kind === "local" || kind === "session") {
    const store = kind === "local" ? window.localStorage : window.sessionStorage;
    const entries = [];
    const total = store.length;
    for (let i = 0; i < total; i++) {
      const k = store.key(i);
      if (k == null) continue;
      if (filterKey && k !== filterKey) continue;
      const v = store.getItem(k);
      const s = v == null ? "" : String(v);
      entries.push({
        name: k,
        value: s.length > MAX_VAL_CHARS ? s.slice(0, MAX_VAL_CHARS) : s,
        value_len: s.length,
      });
      if (entries.length >= MAX_ENTRIES) break;
    }
    return JSON.stringify({
      kind,
      origin,
      entries,
      total: filterKey ? entries.length : total,
      truncated: !filterKey && total > entries.length,
    });
  }

  if (kind === "indexeddb") {
    const entries = [];
    if (window.indexedDB && typeof window.indexedDB.databases === "function") {
      const dbs = await window.indexedDB.databases();
      for (const db of dbs) {
        const name = db && db.name ? String(db.name) : "";
        if (!name) continue;
        if (filterKey && name !== filterKey) continue;
        entries.push({
          name,
          version: typeof db.version === "number" ? db.version : null,
        });
        if (entries.length >= MAX_ENTRIES) break;
      }
      return JSON.stringify({
        kind,
        origin,
        entries,
        total: filterKey ? entries.length : dbs.length,
        truncated: !filterKey && dbs.length > entries.length,
      });
    }
    return JSON.stringify({
      kind,
      origin,
      entries: [],
      total: 0,
      truncated: false,
    });
  }

  return JSON.stringify({ error: "unsupported storage kind: " + kind });
}
