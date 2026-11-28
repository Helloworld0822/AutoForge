import { useMemo } from 'react';
import { getProject } from '../api/client';
import { subscribeProjectWebSocket } from '../api/ws';
import { useLiveSnapshot } from './useLiveSnapshot';

export function useProject(id: string | undefined) {
  const source = useMemo(() => id ? {
    load: getProject.bind(null, id),
    subscribe: subscribeProjectWebSocket.bind(null, id),
  } : null, [id]);

  const { data: project, ...status } = useLiveSnapshot(source, 'Failed to load project');
  return { project, ...status };
}
