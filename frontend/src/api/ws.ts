import type { Project, ProjectDetail } from '../types';

const API_BASE = import.meta.env.VITE_API_URL ?? '';
const API_KEY = import.meta.env.VITE_API_KEY as string | undefined;

function webSocketProtocols(key: string | undefined): string[] {
  if (!key) return [];
  const bytes = new TextEncoder().encode(key);
  const binary = Array.from(bytes, (byte) => String.fromCharCode(byte)).join('');
  const token = btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  return ['autoforge.v1', `autoforge.key.${token}`];
}

const protocols = webSocketProtocols(API_KEY);

export function buildWebSocketUrl(path: string): string {
  const origin =
    API_BASE ||
    `${window.location.protocol === 'https:' ? 'wss:' : 'ws:'}//${window.location.host}`;

  const base = origin.replace(/^http/i, 'ws');
  return new URL(path, base.endsWith('/') ? base : `${base}/`).toString();
}

type WsMessage =
  | { type: 'project'; data: ProjectDetail }
  | { type: 'projects'; data: Project[] };

function parseMessage(raw: string): WsMessage | null {
  try {
    const msg = JSON.parse(raw) as WsMessage;
    if (msg?.type === 'project' || msg?.type === 'projects') {
      return msg;
    }
  } catch {
    return null;
  }
  return null;
}

function connectWebSocket(
  path: string,
  onMessage: (msg: WsMessage) => void,
  onDisconnect?: () => void,
): () => void {
  let ws: WebSocket | null = null;
  let closed = false;
  let retryMs = 1000;

  const connect = () => {
    try {
      ws = new WebSocket(buildWebSocketUrl(path), protocols);
    } catch {
      // A missing or blocked WebSocket API can fail before firing any events.
      onDisconnect?.();
      return;
    }

    ws.onopen = () => {
      retryMs = 1000;
    };

    ws.onmessage = (event) => {
      const msg = parseMessage(String(event.data));
      if (!closed && msg) onMessage(msg);
    };

    ws.onerror = () => {
      ws?.close();
    };

    ws.onclose = () => {
      if (closed) return;
      onDisconnect?.();
      timer = window.setTimeout(connect, retryMs);
      retryMs = Math.min(retryMs * 2, 15000);
    };
  };

  // Defer opening so an immediately cleaned-up effect sends no handshake.
  let timer = window.setTimeout(connect, 0);

  return () => {
    closed = true;
    window.clearTimeout(timer);
    ws?.close();
  };
}

export function subscribeProjectWebSocket(
  id: string,
  onUpdate: (project: ProjectDetail) => void,
  onDisconnect?: () => void,
): () => void {
  return connectWebSocket(
    `/v1/projects/${id}/ws?follow=true`,
    (msg) => {
      if (msg.type === 'project') onUpdate(msg.data);
    },
    onDisconnect,
  );
}

export function subscribeProjectsWebSocket(
  onUpdate: (projects: Project[]) => void,
  onDisconnect?: () => void,
): () => void {
  return connectWebSocket(
    '/v1/projects/ws',
    (msg) => {
      if (msg.type === 'projects') onUpdate(msg.data);
    },
    onDisconnect,
  );
}
