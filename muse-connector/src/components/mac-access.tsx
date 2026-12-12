import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useLanguage } from "@/lib/i18n";

const issues = {
  missing: "打开失败，找不到文件夹。",
  offline: "卷未连接，请重新挂载后检测。",
  account: "打开失败，请检查当前账户的文件夹权限。",
  privacy: "系统拒绝打开，可能受隐私设置限制。",
  changed: "访问已暂停。请核对目录或卷，重新选择后将沿用原有文件权限。",
  unavailable: "打开失败，无法核实目录身份。",
} as const;
type Health = "online" | keyof typeof issues;
type MacAccess = { labels: Record<string, string>; states: Record<string, Health> };

export function useMacAccess(enabled: boolean) {
  const [info, setInfo] = useState<MacAccess>({ labels: {}, states: {} });
  const [checking, setChecking] = useState(false);
  const [failed, setFailed] = useState(false);
  const generation = useRef(0);
  const refresh = useCallback(async () => {
    if (!enabled) return;
    const current = ++generation.current;
    setChecking(true);
    try {
      const data = await invoke<MacAccess>("macos_access_status");
      if (current !== generation.current) return;
      setInfo(data);
      setFailed(false);
    } catch {
      if (current === generation.current) {
        setInfo(previous => ({ labels: previous.labels, states: {} }));
        setFailed(true);
      }
    } finally {
      if (current === generation.current) setChecking(false);
    }
  }, [enabled]);
  useEffect(() => {
    void refresh();
    window.addEventListener("focus", refresh);
    return () => { generation.current++; window.removeEventListener("focus", refresh); };
  }, [refresh]);
  return { ...info, refresh, checking, failed };
}

export function MacRecovery({ path, state, disabled, select, settings }: {
  path: string; state?: Health; disabled: boolean;
  select: () => void; settings: () => void;
}) {
  const { t } = useLanguage();
  if (!state) return null;
  if (state === "online") return <Badge variant="outline">{t("在线")}</Badge>;
  return <div className="flex w-full flex-wrap items-center gap-2 text-caption">
    <span role="status" className="text-status-warning">{t(issues[state])}</span>
    {state === "privacy" && <Button type="button" size="sm" variant="outline" onClick={settings}>{t("打开隐私设置")}</Button>}
    <Button type="button" size="sm" variant="outline" disabled={disabled} aria-label={t("重新选择 {0}", path)} onClick={select}>{t("重新选择")}</Button>
  </div>;
}
