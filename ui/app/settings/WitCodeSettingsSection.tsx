/**
 * WitCode 原生设置分区（ZCode 设置页 → 基础设置 → WitCode）。
 *
 * - 密钥库：初始化 / 解锁 / 锁定，状态与 Rust secrets_* 命令保持一致；
 * - 运行设置：streaming_enabled / max_steps_per_turn / session_budget_usd / workspace_root，
 *   保存会写入 Rust settings.json 并重建引擎（取消正在运行的回复）。
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { AppSettings } from "@zcode/shared";
import { LoaderCircle } from "lucide-react";
import { Button } from "@/components/ui/button.js";
import { cn } from "@/components/lib/utils.js";
import { Input } from "@/components/ui/input.js";
import { Switch } from "@/components/ui/switch.js";
import { useZCodeIntl } from "@/i18n/IntlProvider.js";
import { useOptionalPlatform } from "@/hooks/usePlatform.js";
import { useBaseWorkspaceServices } from "@/hooks/useWorkspaceServices.js";
import { SettingsGroupCard, SettingsRow } from "@/settings/SettingsPageParts.js";
import type { RustSecretsStatus } from "../services/rust.js";
import {
  MAX_MAX_STEPS_PER_TURN,
  MIN_MAX_STEPS_PER_TURN,
  getSecretsStatus,
  getWitcodeRuntimeSettings,
  initializeSecrets,
  isWitcodeSettingsFormDirty,
  lockSecrets,
  parseWitcodeRuntimeSettingsForm,
  runtimeSettingsToForm,
  saveWitcodeRuntimeSettings,
  unlockSecrets,
  type WitcodeRuntimeFormErrorField,
  type WitcodeRuntimeSettingsForm,
} from "../services/witcodeSettings.js";

type SecretAction = "init" | "unlock" | "lock";
type Feedback = { kind: "error" | "success"; text: string };

const DEFAULT_RUNTIME_FORM: WitcodeRuntimeSettingsForm = {
  streamingEnabled: true,
  maxSteps: "16",
  budgetUsd: "",
  workspaceRoot: "",
};

const DEFAULT_SECRET_STATUS: RustSecretsStatus = {
  initialized: false,
  unlocked: false,
};

const SECRET_ACTION_LABEL_KEY: Record<SecretAction, string> = {
  init: "settings.witcode.secrets.initialize",
  unlock: "settings.witcode.secrets.unlock",
  lock: "settings.witcode.secrets.lock",
};

const SECRET_BUSY_LABEL_KEY: Record<SecretAction, string> = {
  init: "settings.witcode.secrets.initializing",
  unlock: "settings.witcode.secrets.unlocking",
  lock: "settings.witcode.secrets.locking",
};

const SECRET_SUCCESS_LABEL_KEY: Record<SecretAction, string> = {
  init: "settings.witcode.secrets.initialized",
  unlock: "settings.witcode.secrets.unlocked",
  lock: "settings.witcode.secrets.locked",
};

const SECRET_TEST_ID: Record<SecretAction, string> = {
  init: "witcode-secret-init",
  unlock: "witcode-secret-unlock",
  lock: "witcode-secret-lock",
};

const RUNTIME_FIELD_ERROR_KEY: Record<WitcodeRuntimeFormErrorField, string> = {
  maxSteps: "settings.witcode.runtime.errorMaxSteps",
  budget: "settings.witcode.runtime.errorBudget",
  workspaceRoot: "settings.witcode.runtime.errorWorkspaceRoot",
};

function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === "string") return error;
  return String(error);
}

export function WitCodeSettingsSection() {
  const { intl } = useZCodeIntl();
  const services = useBaseWorkspaceServices();
  const platform = useOptionalPlatform();
  const t = useCallback(
    (id: string) => intl.formatMessage({ id }),
    [intl],
  );

  const [form, setForm] = useState<WitcodeRuntimeSettingsForm>(DEFAULT_RUNTIME_FORM);
  const [savedForm, setSavedForm] = useState<WitcodeRuntimeSettingsForm | null>(null);
  const [runtimeLoading, setRuntimeLoading] = useState(true);
  const [runtimeSaving, setRuntimeSaving] = useState(false);
  const [runtimeFeedback, setRuntimeFeedback] = useState<Feedback | null>(null);
  const runtimeLoadGeneration = useRef(0);

  const [secretStatus, setSecretStatus] = useState<RustSecretsStatus>(DEFAULT_SECRET_STATUS);
  const [secretStatusLoading, setSecretStatusLoading] = useState(true);
  const [secretLoadFailed, setSecretLoadFailed] = useState(false);
  const [secretPassword, setSecretPassword] = useState("");
  const [secretBusy, setSecretBusy] = useState<SecretAction | null>(null);
  const [secretFeedback, setSecretFeedback] = useState<Feedback | null>(null);
  const secretsLoadGeneration = useRef(0);

  const notifySettingsChanged = useCallback(
    (patch: Record<string, unknown> = {}) => {
      try {
        platform?.syncAppSettings?.(patch as Partial<AppSettings>);
      } catch (error) {
        console.warn("[witcode] 同步设置变更事件失败", error);
      }
    },
    [platform],
  );

  const loadRuntimeSettings = useCallback(async () => {
    const generation = ++runtimeLoadGeneration.current;
    setRuntimeLoading(true);
    setRuntimeFeedback(null);
    try {
      const settings = await getWitcodeRuntimeSettings(services);
      if (generation !== runtimeLoadGeneration.current) return;
      const nextForm = runtimeSettingsToForm(settings);
      setForm(nextForm);
      setSavedForm(nextForm);
    } catch (error) {
      if (generation !== runtimeLoadGeneration.current) return;
      setRuntimeFeedback({ kind: "error", text: errorMessage(error) });
    } finally {
      if (generation === runtimeLoadGeneration.current) {
        setRuntimeLoading(false);
      }
    }
  }, [services]);

  const loadSecretsStatus = useCallback(async () => {
    const generation = ++secretsLoadGeneration.current;
    setSecretStatusLoading(true);
    setSecretLoadFailed(false);
    setSecretFeedback(null);
    try {
      const status = await getSecretsStatus(services);
      if (generation !== secretsLoadGeneration.current) return;
      setSecretStatus(status);
    } catch (error) {
      if (generation !== secretsLoadGeneration.current) return;
      setSecretLoadFailed(true);
      setSecretFeedback({ kind: "error", text: errorMessage(error) });
    } finally {
      if (generation === secretsLoadGeneration.current) {
        setSecretStatusLoading(false);
      }
    }
  }, [services]);

  useEffect(() => {
    void loadRuntimeSettings();
    void loadSecretsStatus();
    return () => {
      runtimeLoadGeneration.current += 1;
      secretsLoadGeneration.current += 1;
    };
  }, [loadRuntimeSettings, loadSecretsStatus]);

  const updateForm = useCallback(
    (patch: Partial<WitcodeRuntimeSettingsForm>) => {
      setForm((current) => ({ ...current, ...patch }));
      setRuntimeFeedback(null);
    },
    [],
  );

  const dirty = useMemo(
    () => savedForm !== null && isWitcodeSettingsFormDirty(savedForm, form),
    [form, savedForm],
  );

  const handleSave = useCallback(async () => {
    if (runtimeLoading || runtimeSaving || savedForm === null) return;
    const parsed = parseWitcodeRuntimeSettingsForm(form);
    if (!parsed.ok) {
      setRuntimeFeedback({
        kind: "error",
        text: t(RUNTIME_FIELD_ERROR_KEY[parsed.field]),
      });
      return;
    }
    setRuntimeSaving(true);
    setRuntimeFeedback(null);
    try {
      const saved = await saveWitcodeRuntimeSettings(services, parsed.settings);
      const nextForm = runtimeSettingsToForm(saved);
      setForm(nextForm);
      setSavedForm(nextForm);
      setRuntimeFeedback({
        kind: "success",
        text: t("settings.witcode.runtime.saved"),
      });
      notifySettingsChanged({
        streamingEnabled: saved.streaming_enabled,
        maxStepsPerTurn: saved.max_steps_per_turn,
        sessionBudgetUsd: saved.session_budget_usd,
        workspaceRoot: saved.workspace_root,
      });
    } catch (error) {
      setRuntimeFeedback({ kind: "error", text: errorMessage(error) });
    } finally {
      setRuntimeSaving(false);
    }
  }, [
    form,
    notifySettingsChanged,
    runtimeLoading,
    runtimeSaving,
    savedForm,
    services,
    t,
  ]);

  const handleSecretAction = useCallback(
    async (action: SecretAction) => {
      if (secretBusy !== null || secretStatusLoading) return;
      if (action !== "lock" && secretPassword.length === 0) {
        setSecretFeedback({
          kind: "error",
          text: t("settings.witcode.secrets.passwordRequired"),
        });
        return;
      }
      setSecretBusy(action);
      setSecretFeedback(null);
      try {
        if (action === "init") {
          await initializeSecrets(services, secretPassword);
        } else if (action === "unlock") {
          await unlockSecrets(services, secretPassword);
        } else {
          await lockSecrets(services);
        }
        if (action !== "lock") {
          setSecretPassword("");
        }
        let nextStatus: RustSecretsStatus;
        try {
          nextStatus = await getSecretsStatus(services);
        } catch {
          nextStatus =
            action === "lock"
              ? { initialized: true, unlocked: false }
              : { initialized: true, unlocked: true };
        }
        setSecretStatus(nextStatus);
        setSecretFeedback({
          kind: "success",
          text: t(SECRET_SUCCESS_LABEL_KEY[action]),
        });
        notifySettingsChanged();
      } catch (error) {
        setSecretFeedback({ kind: "error", text: errorMessage(error) });
      } finally {
        setSecretBusy(null);
      }
    },
    [notifySettingsChanged, secretBusy, secretPassword, secretStatusLoading, services, t],
  );

  const secretAction: SecretAction = !secretStatus.initialized
    ? "init"
    : secretStatus.unlocked
      ? "lock"
      : "unlock";
  const secretActionDisabled =
    secretStatusLoading || secretBusy !== null || secretLoadFailed;
  const secretStatusKey = !secretStatus.initialized
    ? "settings.witcode.secrets.statusUninitialized"
    : secretStatus.unlocked
      ? "settings.witcode.secrets.statusUnlocked"
      : "settings.witcode.secrets.statusLocked";
  const runtimeControlsDisabled =
    runtimeLoading || runtimeSaving || savedForm === null;

  return (
    <section
      data-testid="witcode-settings-section"
      aria-label={t("settings.witcode.title")}
      className="space-y-8"
    >
      {/* ── 密钥库 ── */}
      <div className="space-y-3">
        <div>
          <h3 className="text-ui-base font-semibold text-foreground">
            {t("settings.witcode.secrets.title")}
          </h3>
          <p className="mt-1 max-w-2xl text-ui-base leading-6 text-foreground-subtle">
            {t("settings.witcode.secrets.description")}
          </p>
        </div>
        <SettingsGroupCard>
          <SettingsRow
            searchId="settings.witcode.secrets.title"
            label={t("settings.witcode.secrets.statusLabel")}
            description={t("settings.witcode.secrets.statusDescription")}
            control={
              <span
                data-testid="witcode-secret-status"
                role="status"
                className={cn(
                  "inline-flex items-center rounded-md px-2.5 py-1 text-ui-base font-medium",
                  secretStatus.unlocked
                    ? "bg-success-surface text-success-surface-foreground"
                    : "bg-surface text-foreground-subtle",
                )}
              >
                {t(secretStatusKey)}
              </span>
            }
          />
          <div hidden={secretStatus.unlocked} className="border-t border-border">
            <SettingsRow
              label={t("settings.witcode.secrets.passwordLabel")}
              description={t("settings.witcode.secrets.passwordDescription")}
              control={
                <Input
                  data-testid="witcode-secret-password"
                  type="password"
                  autoComplete={secretStatus.initialized ? "current-password" : "new-password"}
                  placeholder={t("settings.witcode.secrets.passwordPlaceholder")}
                  value={secretPassword}
                  disabled={secretActionDisabled || secretStatus.unlocked}
                  onChange={(event) => {
                    setSecretPassword(event.currentTarget.value);
                    setSecretFeedback(null);
                  }}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" && !secretActionDisabled) {
                      event.preventDefault();
                      void handleSecretAction(secretAction);
                    }
                  }}
                />
              }
            />
          </div>
          <div className="flex flex-wrap items-center justify-between gap-3 border-t border-border px-4 py-3">
            <div className="min-w-0 space-y-1">
              {secretStatusLoading ? (
                <p role="status" className="text-ui-base text-foreground-subtle">
                  {t("settings.witcode.secrets.loading")}
                </p>
              ) : secretFeedback ? (
                <div className="flex flex-wrap items-center gap-2">
                  <p
                    role={secretFeedback.kind === "error" ? "alert" : "status"}
                    className={cn(
                      "text-ui-base",
                      secretFeedback.kind === "error" ? "text-destructive" : "text-success",
                    )}
                  >
                    {secretFeedback.text}
                  </p>
                  {secretLoadFailed ? (
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      onClick={() => void loadSecretsStatus()}
                    >
                      {t("settings.witcode.retry")}
                    </Button>
                  ) : null}
                </div>
              ) : null}
            </div>
            {(["init", "unlock", "lock"] as const).map((action) => {
              const active = secretAction === action;
              const busy = secretBusy === action;
              return (
                <Button
                  key={action}
                  type="button"
                  size="lg"
                  variant={action === "lock" ? "outline" : "default"}
                  data-testid={SECRET_TEST_ID[action]}
                  hidden={!active}
                  disabled={!active || secretActionDisabled}
                  onClick={() => void handleSecretAction(action)}
                >
                  {busy ? (
                    <LoaderCircle className="size-4 animate-spin" aria-hidden="true" />
                  ) : null}
                  {t(busy ? SECRET_BUSY_LABEL_KEY[action] : SECRET_ACTION_LABEL_KEY[action])}
                </Button>
              );
            })}
          </div>
        </SettingsGroupCard>
      </div>

      {/* ── 运行设置 ── */}
      <div className="space-y-3">
        <div>
          <h3 className="text-ui-base font-semibold text-foreground">
            {t("settings.witcode.runtime.title")}
          </h3>
          <p className="mt-1 max-w-2xl text-ui-base leading-6 text-foreground-subtle">
            {t("settings.witcode.runtime.description")}
          </p>
        </div>
        <SettingsGroupCard>
          <SettingsRow
            searchId="settings.witcode.runtime.streamingLabel"
            label={t("settings.witcode.runtime.streamingLabel")}
            description={t("settings.witcode.runtime.streamingDescription")}
            control={
              <Switch
                data-testid="witcode-streaming-toggle"
                aria-label={t("settings.witcode.runtime.streamingLabel")}
                checked={form.streamingEnabled}
                disabled={runtimeControlsDisabled}
                onCheckedChange={(checked) => updateForm({ streamingEnabled: checked })}
              />
            }
          />
          <SettingsRow
            searchId="settings.witcode.runtime.maxStepsLabel"
            label={t("settings.witcode.runtime.maxStepsLabel")}
            description={t("settings.witcode.runtime.maxStepsDescription")}
            control={
              <Input
                data-testid="witcode-max-steps"
                aria-label={t("settings.witcode.runtime.maxStepsLabel")}
                type="number"
                min={MIN_MAX_STEPS_PER_TURN}
                max={MAX_MAX_STEPS_PER_TURN}
                step={1}
                inputMode="numeric"
                className="w-32"
                value={form.maxSteps}
                disabled={runtimeControlsDisabled}
                onChange={(event) => updateForm({ maxSteps: event.currentTarget.value })}
              />
            }
          />
          <SettingsRow
            searchId="settings.witcode.runtime.budgetLabel"
            label={t("settings.witcode.runtime.budgetLabel")}
            description={t("settings.witcode.runtime.budgetDescription")}
            control={
              <Input
                data-testid="witcode-budget"
                aria-label={t("settings.witcode.runtime.budgetLabel")}
                type="number"
                min={0}
                step="0.01"
                inputMode="decimal"
                className="w-40"
                placeholder={t("settings.witcode.runtime.budgetPlaceholder")}
                value={form.budgetUsd}
                disabled={runtimeControlsDisabled}
                onChange={(event) => updateForm({ budgetUsd: event.currentTarget.value })}
              />
            }
          />
          <SettingsRow
            searchId="settings.witcode.runtime.workspaceRootLabel"
            controlLayout="wide"
            label={t("settings.witcode.runtime.workspaceRootLabel")}
            description={t("settings.witcode.runtime.workspaceRootDescription")}
            control={
              <Input
                data-testid="witcode-workspace-root"
                aria-label={t("settings.witcode.runtime.workspaceRootLabel")}
                type="text"
                placeholder={t("settings.witcode.runtime.workspaceRootPlaceholder")}
                value={form.workspaceRoot}
                disabled={runtimeControlsDisabled}
                onChange={(event) => updateForm({ workspaceRoot: event.currentTarget.value })}
              />
            }
          />
          <div className="flex flex-wrap items-center justify-between gap-3 border-t border-border px-4 py-3">
            <div className="min-w-0 space-y-1">
              <p className="text-ui-base text-foreground-subtle">
                {t("settings.witcode.runtime.restartHint")}
              </p>
              {runtimeLoading ? (
                <p role="status" className="text-ui-base text-foreground-subtle">
                  {t("settings.witcode.runtime.loading")}
                </p>
              ) : runtimeFeedback ? (
                <div className="flex flex-wrap items-center gap-2">
                  <p
                    role={runtimeFeedback.kind === "error" ? "alert" : "status"}
                    className={cn(
                      "text-ui-base",
                      runtimeFeedback.kind === "error" ? "text-destructive" : "text-success",
                    )}
                  >
                    {runtimeFeedback.text}
                  </p>
                  {runtimeFeedback.kind === "error" && savedForm === null ? (
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      onClick={() => void loadRuntimeSettings()}
                    >
                      {t("settings.witcode.retry")}
                    </Button>
                  ) : null}
                </div>
              ) : null}
            </div>
            <Button
              type="button"
              size="lg"
              data-testid="witcode-save-settings"
              disabled={runtimeLoading || runtimeSaving || savedForm === null || !dirty}
              onClick={() => void handleSave()}
            >
              {runtimeSaving ? (
                <LoaderCircle className="size-4 animate-spin" aria-hidden="true" />
              ) : null}
              {t(
                runtimeSaving
                  ? "settings.witcode.runtime.saving"
                  : "settings.witcode.runtime.save",
              )}
            </Button>
          </div>
        </SettingsGroupCard>
      </div>
    </section>
  );
}
