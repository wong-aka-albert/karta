/**
 * 画布分层方向状态 hook。
 *
 * 本文件包含:
 * - [`useGraphDirection`] —本地组件内方向状态、稳定 toggle 与 setDirection；不写入 recipe、URL 或存储。
 */

import { useCallback, useState, type Dispatch, type SetStateAction } from "react";
import { toggleGraphDirection, type GraphDirection } from "../shared/graphDirection";

export interface UseGraphDirectionResult {
  direction: GraphDirection;
  setDirection: Dispatch<SetStateAction<GraphDirection>>;
  toggleDirection: () => void;
}

export function useGraphDirection(initialDirection: GraphDirection = "RIGHT"): UseGraphDirectionResult {
  const [direction, setDirection] = useState<GraphDirection>(initialDirection);
  const toggleDirection = useCallback(() => {
    setDirection(toggleGraphDirection);
  }, []);
  return { direction, setDirection, toggleDirection };
}
