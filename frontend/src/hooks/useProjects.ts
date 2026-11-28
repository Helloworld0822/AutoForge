import { listProjects } from '../api/client';
import { subscribeProjectsWebSocket } from '../api/ws';
import { useLiveSnapshot } from './useLiveSnapshot';

const source = { load: listProjects, subscribe: subscribeProjectsWebSocket };

export function useProjects() {
  const { data, ...status } = useLiveSnapshot(source, '목록 로드 실패');
  return { projects: data ?? [], ...status };
}
