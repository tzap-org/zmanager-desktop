import { useEffect } from "react";

import { Button } from "../../components/ui/button";
import { useZManagerActions, useZManagerSnapshot } from "../AppProviders";
import { translatorForSnapshot } from "../shell/shellHelpers";

export function MacOSFinderPage() {
  const snapshot = useZManagerSnapshot();
  const { handleDialogIntent } = useZManagerActions();
  const { t } = translatorForSnapshot(snapshot);
  const integration = snapshot.runtime.finderIntegration;
  const status = integration?.status;
  const test = status?.test;
  const pending = test?.state === "pending";
  const unavailable = t("preferences.macosFinder.unknown");
  const unknownHandler = status?.handlerState === "missing"
    ? t("preferences.macosFinder.noHandler")
    : unavailable;

  useEffect(() => {
    handleDialogIntent({ type: "macosFinderIntegration", action: "status" });
  }, [handleDialogIntent]);

  return (
    <section className="space-y-5" data-pref-page="macosFinder">
      <h3 className="text-xl font-semibold tracking-tight">{t("preferences.macosFinder.title")}</h3>
      <dl className="space-y-3 rounded-xl border p-4 text-sm">
        <div>
          <dt className="font-semibold">{t("preferences.windowsShell.currentCopy")}</dt>
          <dd className="break-all">{status?.thisCopy ?? unavailable}</dd>
        </div>
        <div>
          <dt className="font-semibold">{t("preferences.macosFinder.handler")}</dt>
          <dd className="break-all">{status?.defaultHandler ?? unknownHandler}</dd>
        </div>
        <div>
          <dt className="font-semibold">{t("preferences.macosFinder.providers")}</dt>
          <dd>
            {status?.providers?.length ? (
              <ul className="space-y-2">
                {status.providers.map((provider, index) => (
                  <li key={`${provider.extensionPath}-${index}`} className="break-all">
                    {provider.appPath} <span className="text-muted-foreground">({t(`preferences.macosFinder.election.${provider.election}`)})</span>
                  </li>
                ))}
              </ul>
            ) : status?.providers ? t("preferences.macosFinder.noProviders") : unavailable}
          </dd>
        </div>
      </dl>
      {(status?.providers?.length ?? 0) > 1 ? (
        <p className="text-sm text-amber-700 dark:text-amber-300">{t("preferences.macosFinder.duplicateWarning")}</p>
      ) : null}
      <div className="flex flex-wrap gap-2">
        <Button type="button" variant="dialog" size="unset" disabled={integration?.busy || pending}
          onClick={() => handleDialogIntent({ type: "macosFinderIntegration", action: "repair" })}>
          {t("preferences.macosFinder.repair")}
        </Button>
        <Button type="button" variant="dialog" size="unset" disabled={integration?.busy}
          onClick={() => handleDialogIntent({ type: "macosFinderIntegration", action: "startTest" })}>
          {t(pending ? "preferences.macosFinder.reopenTestFolder" : "preferences.macosFinder.test")}
        </Button>
        <Button type="button" variant="dialog" size="unset" disabled={integration?.busy}
          onClick={() => handleDialogIntent({ type: "macosFinderIntegration", action: "status" })}>
          {t("common.refresh")}
        </Button>
      </div>
      <div className="space-y-2 text-sm" role="status">
        {integration?.error ? <p>{t("preferences.macosFinder.error")}</p> : null}
        {status?.repair ? <p>{t(`preferences.macosFinder.repair.${status.repair}`)}</p> : null}
        {test ? (
          <>
            <p>{t(`preferences.macosFinder.test.${test.state}`)}</p>
            {test.provider ? <p className="break-all">{t("preferences.macosFinder.clickedProvider")} {test.provider}</p> : null}
            {test.receiver ? <p className="break-all">{t("preferences.macosFinder.receiver")} {test.receiver}</p> : null}
            {test.receiver && test.defaultHandler && test.receiver !== test.defaultHandler ? (
              <p className="break-all">{t("preferences.macosFinder.differentReceiver")} {test.defaultHandler}</p>
            ) : null}
          </>
        ) : null}
      </div>
    </section>
  );
}
