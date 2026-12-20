import { useTranslation } from "react-i18next";

export function Placeholder({ icon, title, body, milestone }: { icon: string; title: string; body: string; milestone: number }) {
  const { t } = useTranslation();
  return (
    <div className="rk-placeholder">
      <div className="rk-placeholder-inner">
        <i className={`ph ${icon} rk-placeholder-icon`} />
        <span className="rk-label">{t("placeholder.milestone", { n: milestone })}</span>
        <div className="rk-placeholder-title">{title}</div>
        <div className="rk-placeholder-body">{body}</div>
      </div>
    </div>
  );
}
