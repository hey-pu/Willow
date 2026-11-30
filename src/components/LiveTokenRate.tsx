import { useI18n } from "@/lib/i18n";
import { formatLiveTokenRate } from "@/lib/liveTokenRate";
import { useLiveTokenRate } from "@/lib/useLiveTokenRate";

export function LiveTokenRate({ compact = false }: { compact?: boolean }) {
  const { t } = useI18n();
  const rate = useLiveTokenRate();
  return (
    <div className={compact ? "mt-3 rounded-xl bg-card px-4 py-3" : "rounded-xl border bg-card px-5 py-4"}>
      <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
        <span className="text-xs text-muted-foreground">{t("liveTokens.label")}</span>
        <span className="text-lg font-semibold tabular-nums" role="status" aria-label={t("liveTokens.label")}>
          {rate.status === "ready" && rate.tokensPerSecond !== null
            ? `${formatLiveTokenRate(rate.tokensPerSecond)} Token/s`
            : t(rate.status === "error" ? "liveTokens.unavailable" : "liveTokens.loading")}
        </span>
      </div>
      <p className="mt-1 text-[11px] leading-relaxed text-muted-foreground">{t("liveTokens.description")}</p>
      <div className="mt-2 flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 border-t border-border/60 pt-2">
        <span className="text-xs text-muted-foreground">{t("liveTokens.generationLabel")}</span>
        <span className="text-lg font-semibold tabular-nums" role="status" aria-label={t("liveTokens.generationLabel")}>
          {rate.status === "ready" && rate.generationTokensPerSecond !== null
            ? `${formatLiveTokenRate(rate.generationTokensPerSecond)} Token/s`
            : t(rate.status === "error" ? "liveTokens.unavailable" : "liveTokens.loading")}
        </span>
      </div>
      <p className="mt-1 text-[11px] leading-relaxed text-muted-foreground">{t("liveTokens.generationDescription")}</p>
      {rate.status === "error" && (
        <button type="button" onClick={() => void rate.reload()} className="mt-1 text-xs text-primary hover:underline">
          {t("common.retry")}
        </button>
      )}
    </div>
  );
}
