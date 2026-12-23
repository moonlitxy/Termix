import { useEffect, useRef, useState } from "react";
import {
  AVATAR_NAME_MAX,
  AVATARS,
  CUSTOM_AVATAR_ID,
  DEFAULT_AVATAR,
  DEFAULT_AVATAR_ID,
  getAvatar,
  isDefaultAvatar,
  loadAvatarId,
  loadAvatarNames,
  loadCustomAvatar,
  readAvatarFile,
  saveAvatarId,
  saveAvatarName,
  saveCustomAvatar,
} from "../lib/avatar";
import { getLang, useT, type Lang } from "../lib/i18n";
import { Icon } from "./Icon";
import { useApp } from "../store/app";
import { useUpdate } from "../store/update";
import { toast } from "../store/feedback";
import { ipc } from "../lib/ipc";
import { windowControls } from "../lib/windowControls";
import {
  applyAppearance,
  loadSettings,
  saveSettings,
  SETTINGS_CHANGE_EVENT,
} from "../lib/settings";

export function UserAvatarMenu() {
  const t = useT();
  const setActivity = useApp((s) => s.setActivity);
  const checking = useUpdate((s) => s.checking);
  const updateInfo = useUpdate((s) => s.info);
  const [avatarOpen, setAvatarOpen] = useState(false);
  const [pickAvatarOpen, setPickAvatarOpen] = useState(false);
  const [avatarId, setAvatarId] = useState(loadAvatarId);
  const [avatarNames, setAvatarNames] = useState<Record<string, string>>(
    loadAvatarNames
  );
  const [customAvatar, setCustomAvatar] = useState(loadCustomAvatar);
  const avatarInputRef = useRef<HTMLInputElement>(null);
  const nameInputRef = useRef<HTMLInputElement>(null);
  const [nameEditing, setNameEditing] = useState(false);
  const [nameDraft, setNameDraft] = useState("");
  const [curTheme, setCurTheme] = useState<"dark" | "light">(
    () => loadSettings().theme
  );
  const [curLang, setCurLang] = useState<Lang>(getLang);
  const selectedAvatar = getAvatar(avatarId);
  const avatar =
    selectedAvatar.id === CUSTOM_AVATAR_ID && customAvatar
      ? { ...selectedAvatar, src: customAvatar, name: t("avatar.custom"), bg: "#64748b" }
      : selectedAvatar;
  const avatarSrc = avatar.src;
  const avatarName = (id: string) => t(`avatar.${id}`);
  const defaultAvatarName =
    avatar.id === DEFAULT_AVATAR_ID ? t("avatar.defaultName") : avatarName(avatar.id);
  const displayAvatarName = avatarNames[avatar.id] ?? defaultAvatarName;

  useEffect(() => {
    const sync = () => {
      setCurLang(getLang());
      setCurTheme(loadSettings().theme);
    };
    sync();
    window.addEventListener(SETTINGS_CHANGE_EVENT, sync);
    return () => window.removeEventListener(SETTINGS_CHANGE_EVENT, sync);
  }, []);

  useEffect(() => {
    if (!avatarOpen) {
      setPickAvatarOpen(false);
      setNameEditing(false);
    }
  }, [avatarOpen]);

  useEffect(() => {
    if (!avatarOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setAvatarOpen(false);
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [avatarOpen]);

  useEffect(() => {
    if (!nameEditing) return;
    nameInputRef.current?.focus();
    nameInputRef.current?.select();
  }, [nameEditing]);

  const pickAvatar = (id: string) => {
    setAvatarId(id);
    saveAvatarId(id);
    setNameEditing(false);
    setNameDraft("");
  };

  const toggleAvatarPicker = () => {
    setPickAvatarOpen((open) => !open);
  };

  const startEditAvatarName = () => {
    setNameDraft(displayAvatarName);
    setNameEditing(true);
  };

  const commitAvatarName = () => {
    const next = nameDraft.trim().slice(0, AVATAR_NAME_MAX);
    saveAvatarName(avatar.id, next);
    setAvatarNames((prev) => {
      const names = { ...prev };
      if (next) names[avatar.id] = next;
      else delete names[avatar.id];
      return names;
    });
    setNameEditing(false);
    setNameDraft("");
  };

  const cancelEditAvatarName = () => {
    setNameEditing(false);
    setNameDraft("");
  };

  const uploadAvatar = async (file: File | undefined) => {
    if (!file) return;
    try {
      const src = await readAvatarFile(file);
      saveCustomAvatar(src);
      setCustomAvatar(src);
      pickAvatar(CUSTOM_AVATAR_ID);
      setPickAvatarOpen(false);
      toast.success(t("avatar.uploadSuccess"));
    } catch (error) {
      toast.error(t("avatar.uploadFailed", { e: String(error) }));
    }
  };

  const handleSwitchTheme = (theme: "dark" | "light") => {
    const next = { ...loadSettings(), theme };
    saveSettings(next);
    applyAppearance(next);
  };

  const handleSwitchLang = (lang: Lang) => {
    const next = { ...loadSettings(), lang };
    saveSettings(next);
  };

  const handleCheckUpdate = async () => {
    const info = await useUpdate.getState().check();
    if (!info) {
      toast.error(t("st.updateCheckFailed"));
      return;
    }
    if (info.hasUpdate) {
      setAvatarOpen(false);
      useUpdate.getState().openDialog();
      return;
    }
    toast.success(t("st.updateLatest", { v: info.currentVersion }));
  };

  return (
    <div className="user-avatar-wrap">
      <button
        className={"user-avatar" + (avatarOpen ? " is-active" : "")}
        type="button"
        title={`${t("titlebar.userMenu")} (${displayAvatarName})`}
        aria-label={t("titlebar.userMenu")}
        aria-haspopup="menu"
        aria-expanded={avatarOpen}
        style={{ background: avatar.bg }}
        onClick={() => setAvatarOpen((v) => !v)}
      >
        <img className="user-avatar__img" src={avatarSrc} alt="" />
      </button>
      {avatarOpen && (
        <>
          <div
            className="user-avatar-backdrop"
            onClick={() => setAvatarOpen(false)}
          />
          <div
            className="ctx-menu user-avatar-menu"
            role="menu"
            aria-label={t("titlebar.userMenu")}
          >
            <div className="user-avatar__card">
              <div
                className="user-avatar__badge"
                style={{ background: avatar.bg }}
                role="button"
                tabIndex={0}
                title={t("avatar.switchAvatar")}
                aria-label={t("avatar.switchAvatar")}
                onClick={toggleAvatarPicker}
                onKeyDown={(event) => {
                  if (event.key === "Enter" || event.key === " ") {
                    event.preventDefault();
                    toggleAvatarPicker();
                  }
                }}
              >
                <img src={avatarSrc} alt="" />
              </div>
              <div className="user-avatar__meta">
                <div className="user-avatar__name-row">
                  {nameEditing ? (
                    <input
                      ref={nameInputRef}
                      className="user-avatar__name-input"
                      value={nameDraft}
                      maxLength={AVATAR_NAME_MAX}
                      aria-label={t("avatar.editName")}
                      onChange={(event) => setNameDraft(event.target.value)}
                      onBlur={commitAvatarName}
                      onKeyDown={(event) => {
                        if (event.key === "Enter") {
                          event.preventDefault();
                          commitAvatarName();
                        } else if (event.key === "Escape") {
                          event.preventDefault();
                          cancelEditAvatarName();
                        }
                      }}
                    />
                  ) : (
                    <button
                      type="button"
                      className="user-avatar__name"
                      title={t("avatar.editName")}
                      onClick={startEditAvatarName}
                    >
                      <span>{displayAvatarName}</span>
                      <Icon name="edit" size={11} />
                    </button>
                  )}
                </div>
                <div className="user-avatar__hint">{t("avatar.hint")}</div>
              </div>
            </div>

            {pickAvatarOpen && (
              <div className="user-avatar__picker-wrap">
                <div className="user-avatar__grid">
                  <button
                    type="button"
                    className={
                      "user-avatar__pick user-avatar__pick--default" +
                      (isDefaultAvatar(avatarId) ? " is-active" : "")
                    }
                    title={t("avatar.default")}
                    aria-label={t("avatar.default")}
                    onClick={() => pickAvatar(DEFAULT_AVATAR_ID)}
                  >
                    <img src={DEFAULT_AVATAR.src} alt="" />
                  </button>
                  {AVATARS.map((a) => (
                    <button
                      key={a.id}
                      type="button"
                      className={
                        "user-avatar__pick" + (a.id === avatarId ? " is-active" : "")
                      }
                      title={avatarName(a.id)}
                      style={{ background: a.bg }}
                      onClick={() => pickAvatar(a.id)}
                    >
                      <img src={a.src} alt="" />
                    </button>
                  ))}
                </div>
                <input
                  ref={avatarInputRef}
                  className="user-avatar__file"
                  type="file"
                  accept="image/png,image/jpeg,image/webp,image/gif"
                  onChange={(event) => {
                    void uploadAvatar(event.target.files?.[0]);
                    event.target.value = "";
                  }}
                />
                <button
                  type="button"
                  className="ctx-menu__item user-avatar__upload"
                  onClick={() => avatarInputRef.current?.click()}
                >
                  <Icon name="upload" size={13} />
                  {t("avatar.upload")}
                </button>
              </div>
            )}

            <div className="ctx-menu__sep" />

            <div className="user-avatar__menu-row">
              <span className="user-avatar__menu-label">
                <Icon name="eye" size={12} />
                {t("avatar.theme")}
              </span>
              <div className="st-seg user-avatar__menu-seg">
                {(["dark", "light"] as const).map((m) => (
                  <button
                    key={m}
                    type="button"
                    className={"st-seg__btn" + (curTheme === m ? " is-active" : "")}
                    onClick={() => handleSwitchTheme(m)}
                  >
                    {m === "dark" ? t("st.theme.dark") : t("st.theme.light")}
                  </button>
                ))}
              </div>
            </div>

            <div className="user-avatar__menu-row">
              <span className="user-avatar__menu-label">
                <Icon name="settings" size={12} />
                {t("avatar.language")}
              </span>
              <div className="st-seg user-avatar__menu-seg">
                <button
                  type="button"
                  className={"st-seg__btn" + (curLang === "zh" ? " is-active" : "")}
                  onClick={() => handleSwitchLang("zh")}
                >
                  中文
                </button>
                <button
                  type="button"
                  className={"st-seg__btn" + (curLang === "en" ? " is-active" : "")}
                  onClick={() => handleSwitchLang("en")}
                >
                  EN
                </button>
              </div>
            </div>

            <div className="ctx-menu__sep" />

            <button
              type="button"
              className="ctx-menu__item"
              onClick={() => {
                setAvatarOpen(false);
                setActivity("settings");
              }}
            >
              <Icon name="settings" size={12} />
              <span>{t("titlebar.settings")}</span>
            </button>
            <button
              type="button"
              className="ctx-menu__item"
              disabled={checking}
              onClick={() => void handleCheckUpdate()}
            >
              <Icon name="refresh" size={12} />
              <span>
                {checking
                  ? t("st.checking")
                  : updateInfo?.hasUpdate
                    ? "发现新版本"
                    : t("st.check")}
              </span>
              <span className="user-avatar__menu-tag">
                {updateInfo?.hasUpdate
                  ? `v${updateInfo.latestVersion}`
                  : `v${__TERMIX_VERSION__}`}
              </span>
            </button>
            <button
              type="button"
              className="ctx-menu__item"
              onClick={() => {
                setAvatarOpen(false);
                useApp.getState().setHelpAnchor(null);
                setActivity("help");
              }}
            >
              <Icon name="help" size={12} />
              <span>{t("rail.help")}</span>
            </button>
            <button
              type="button"
              className="ctx-menu__item"
              onClick={() => {
                setAvatarOpen(false);
                void ipc
                  .openExternal("https://github.com/moonlitxy/Termix")
                  .catch(() => {});
              }}
            >
              <Icon name="terminal" size={12} />
              <span>{t("avatar.community")}</span>
              <Icon name="chevron-right" size={11} className="user-avatar__menu-arrow" />
            </button>
            <button
              type="button"
              className="ctx-menu__item"
              onClick={() => {
                setAvatarOpen(false);
                void ipc
                  .openExternal("https://github.com/moonlitxy/Termix/issues")
                  .catch(() => {});
              }}
            >
              <Icon name="alert-circle" size={12} />
              <span>{t("avatar.reportIssue")}</span>
              <Icon name="chevron-right" size={11} className="user-avatar__menu-arrow" />
            </button>

            <div className="ctx-menu__sep" />

            <button
              type="button"
              className="ctx-menu__item user-avatar__menu-exit"
              onClick={() => void windowControls.close()}
            >
              <Icon name="x-circle" size={12} />
              <span>{t("avatar.quitApp")}</span>
            </button>
          </div>
        </>
      )}
    </div>
  );
}
