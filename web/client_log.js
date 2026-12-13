/**
 * Client-side browser error and telemetry batcher backed by fetchLater() with a low-priority fallback.
 */

export const CLIENT_LOG_ENDPOINT = '/api/client-log';
const CLIENT_LOG_BATCH_WINDOW_MS = 1500;
const CLIENT_LOG_MAX_QUEUE = 40;
const CLIENT_LOG_MAX_BATCH_BYTES = 48 * 1024;
const CLIENT_LOG_DEDUPE_MS = 5000;

let activeClientLogger = null;

function clientLogTruncate(val, maxLen) {
  const s = String(val ?? '');
  return s.length > maxLen ? `${s.slice(0, maxLen)}...` : s;
}

function createClientPageSessionId() {
  if (typeof globalThis.crypto?.randomUUID === 'function') {
    return globalThis.crypto.randomUUID();
  }
  return `pg-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function createFallbackFetchLater({ documentObj, fetchFn, sendBeaconFn, RequestCtor }) {
  return function fallbackFetchLater(url, init = {}) {
    let timeoutHandle = null;
    let activated = false;

    const sendNow = () => {
      if (!(init.signal && init.signal.aborted)) {
        const supportsKeepalive = Boolean(RequestCtor?.prototype && 'keepalive' in RequestCtor.prototype);
        if (fetchFn && (supportsKeepalive || init.method !== 'POST' || init.headers)) {
          try {
            Promise.resolve(
              fetchFn(url, {
                method: init.method || 'POST',
                headers: init.headers,
                body: init.body,
                keepalive: true,
                priority: 'low',
              }),
            ).catch(() => {});
            activated = true;
          } catch {}
        } else if (typeof sendBeaconFn === 'function') {
          try {
            activated = Boolean(sendBeaconFn(url, init.body));
          } catch {}
        }
      }
      destroy();
    };

    const onVisibilityChange = () => {
      if (documentObj?.visibilityState === 'hidden') sendNow();
    };

    const destroy = () => {
      documentObj?.removeEventListener?.('visibilitychange', onVisibilityChange);
      if (timeoutHandle !== null) {
        clearTimeout(timeoutHandle);
        timeoutHandle = null;
      }
    };

    if (documentObj?.visibilityState === 'hidden') {
      queueMicrotask(sendNow);
    } else {
      documentObj?.addEventListener?.('visibilitychange', onVisibilityChange);
      if (typeof init.activateAfter === 'number' && init.activateAfter >= 0) {
        timeoutHandle = setTimeout(sendNow, init.activateAfter);
      }
    }

    if (init.signal) {
      init.signal.addEventListener('abort', destroy, { once: true });
    }

    return {
      get activated() {
        return activated;
      },
    };
  };
}

export function createClientLogger({
  mode = 'live',
  endpoint = CLIENT_LOG_ENDPOINT,
  batchWindowMs = CLIENT_LOG_BATCH_WINDOW_MS,
  maxQueueSize = CLIENT_LOG_MAX_QUEUE,
  maxBatchBytes = CLIENT_LOG_MAX_BATCH_BYTES,
  dedupeWindowMs = CLIENT_LOG_DEDUPE_MS,
  nowFn = () => Date.now(),
  documentObj = globalThis.document,
  fetchLaterFn = globalThis.fetchLater,
  fetchFn = globalThis.fetch?.bind(globalThis),
  sendBeaconFn = globalThis.navigator?.sendBeacon?.bind(globalThis.navigator),
  RequestCtor = globalThis.Request,
  AbortControllerCtor = globalThis.AbortController,
} = {}) {
  const isLive = mode === 'live';
  const pageSessionId = createClientPageSessionId();
  const scheduleFetchLater =
    typeof fetchLaterFn === 'function'
      ? fetchLaterFn
      : createFallbackFetchLater({ documentObj, fetchFn, sendBeaconFn, RequestCtor });

  const eventQueue = [];
  const recentKeys = new Map();
  let fetchLaterResult = null;
  let fetchLaterController = null;
  let queuedTotal = 0;
  let droppedDuplicates = 0;

  function scheduleBatch() {
    if (fetchLaterController) {
      fetchLaterController.abort();
    }
    fetchLaterController = typeof AbortControllerCtor === 'function' ? new AbortControllerCtor() : null;
    const body = JSON.stringify({ events: eventQueue });
    try {
      fetchLaterResult = scheduleFetchLater(endpoint, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body,
        signal: fetchLaterController?.signal,
        activateAfter: batchWindowMs,
      });
    } catch {
      fetchLaterResult = null;
    }
  }

  function report(raw = {}) {
    if (!isLive || !raw) return false;
    const targetUrl = String(raw.url || '');
    if (targetUrl.includes(endpoint)) return false;

    const level = String(raw.level || 'error').toLowerCase();
    const kind = clientLogTruncate(raw.kind || 'client_event', 80);
    const message = clientLogTruncate(raw.message || kind, 1000);
    const code = raw.code ? clientLogTruncate(raw.code, 80) : undefined;
    const now = nowFn();
    const dedupeKey = `${level}|${kind}|${code || ''}|${message}`;
    const prevTs = recentKeys.get(dedupeKey);
    if (prevTs !== undefined && now - prevTs < dedupeWindowMs) {
      droppedDuplicates += 1;
      return false;
    }
    recentKeys.set(dedupeKey, now);
    if (recentKeys.size > 120) {
      for (const [k, ts] of recentKeys) {
        if (now - ts >= dedupeWindowMs) recentKeys.delete(k);
      }
    }

    if (fetchLaterResult?.activated || eventQueue.length >= maxQueueSize) {
      fetchLaterController = null;
      fetchLaterResult = null;
      eventQueue.length = 0;
    }

    const entry = {
      level,
      kind,
      message,
      page_session_id: pageSessionId,
      client_ts: new Date(now).toISOString(),
    };
    if (targetUrl) entry.url = clientLogTruncate(targetUrl, 300);
    if (raw.stack) entry.stack = clientLogTruncate(raw.stack, 2500);
    if (Number.isFinite(raw.line)) entry.line = Math.max(0, Math.trunc(raw.line));
    if (Number.isFinite(raw.col)) entry.col = Math.max(0, Math.trunc(raw.col));
    if (Number.isFinite(raw.status)) entry.status = Math.max(0, Math.trunc(raw.status));
    if (code) entry.code = code;
    if (raw.context && typeof raw.context === 'object') entry.context = raw.context;

    eventQueue.push(entry);
    while (eventQueue.length > 1 && JSON.stringify({ events: eventQueue }).length > maxBatchBytes) {
      eventQueue.shift();
    }
    queuedTotal += 1;
    scheduleBatch();
    return true;
  }

  return {
    isLive,
    pageSessionId,
    report,
    reportApiError({ url, method, status, code, message } = {}) {
      const numericStatus = Number(status) || 0;
      const level = numericStatus === 0 || numericStatus >= 500 ? 'error' : 'warn';
      return report({
        level,
        kind: 'api_error',
        url,
        status: numericStatus,
        code,
        message: message || `API error ${numericStatus}`,
        context: method ? { method } : undefined,
      });
    },
    reportSseState(state) {
      if (state === 'reconnecting' || state === 'closed') {
        return report({
          level: state === 'closed' ? 'error' : 'warn',
          kind: 'sse_state',
          url: '/api/events',
          message: `Companion SSE stream ${state}`,
          context: { state },
        });
      }
      return false;
    },
    reportSpriteError({ atlas, url, reason } = {}) {
      return report({
        level: 'warn',
        kind: 'sprite_error',
        url,
        message: `Tree sprite asset failed (${atlas || 'unknown'}): ${reason || 'load error'}`,
        context: { atlas: atlas || null },
      });
    },
    dispose() {
      if (fetchLaterController) {
        fetchLaterController.abort();
        fetchLaterController = null;
      }
      fetchLaterResult = null;
      eventQueue.length = 0;
    },
    getStats() {
      return {
        queuedTotal,
        pendingCount: fetchLaterResult?.activated ? 0 : eventQueue.length,
        droppedDuplicates,
      };
    },
  };
}

export function installGlobalClientLogger(logger, { windowObj = globalThis.window } = {}) {
  if (!logger || !logger.isLive || !windowObj?.addEventListener) {
    return () => {};
  }
  const onError = (ev) => {
    const target = ev?.target;
    if (target && target !== windowObj && (target.src || target.href)) {
      logger.report({
        level: 'warn',
        kind: 'resource_error',
        url: target.src || target.href,
        message: `Failed to load resource <${String(target.tagName || 'asset').toLowerCase()}>`,
      });
      return;
    }
    const err = ev?.error;
    logger.report({
      level: 'error',
      kind: 'window_error',
      message: ev?.message || err?.message || 'Uncaught window error',
      url: ev?.filename || windowObj.location?.href,
      line: ev?.lineno,
      col: ev?.colno,
      stack: err?.stack,
    });
  };
  const onRejection = (ev) => {
    const reason = ev?.reason;
    const isErr = reason instanceof Error || (reason && typeof reason === 'object' && 'message' in reason);
    logger.report({
      level: 'error',
      kind: 'unhandled_rejection',
      message: isErr ? String(reason.message || 'Unhandled promise rejection') : String(reason || 'Unhandled promise rejection'),
      url: windowObj.location?.href,
      stack: isErr ? reason.stack : undefined,
      code: isErr && reason.code ? String(reason.code) : undefined,
      status: isErr && Number.isFinite(reason.status) ? reason.status : undefined,
    });
  };
  windowObj.addEventListener('error', onError, true);
  windowObj.addEventListener('unhandledrejection', onRejection);
  return () => {
    windowObj.removeEventListener('error', onError, true);
    windowObj.removeEventListener('unhandledrejection', onRejection);
  };
}

export function setActiveClientLogger(logger) {
  activeClientLogger = logger || null;
  return activeClientLogger;
}

export function getActiveClientLogger() {
  return activeClientLogger;
}
