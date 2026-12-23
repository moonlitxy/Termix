import { useEffect, useMemo, useRef, useState } from "react";
import { Icon } from "./Icon";
import { useApp } from "../store/app";
import { ipc } from "../lib/ipc";
import { applyVariables, buildVarDefs, type VarDef } from "../lib/variables";
import { confirmDialog, toast } from "../store/feedback";
import { useFocusTrap } from "../lib/focusTrap";
import { useT } from "../lib/i18n";
import { scheduleRemoteCommandSync } from "../lib/shellCommand";
import { terminalRegistry } from "../lib/terminalRegistry";
import { selectWorkspaceTargetTab } from "../lib/workspaceTarget";
import {
  buildSnippetSections,
  snippetInputWithoutGroup,
} from "../lib/snippetSections";
import type { Snippet, SnippetInput } from "../types";

const EMPTY: SnippetInput = { title: "", command: "", groupIds: [] };

export function SnippetsView() {
  const tr = useT();
  const groups = useApp((s) => s.groups);
  const loadGroups = useApp((s) => s.loadGroups);
  const tabs = useApp((s) => s.tabs);
  const activeTabId = useApp((s) => s.activeTabId);
  const [snippets, setSnippets] = useState<Snippet[]>([]);
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [batchMode, setBatchMode] = useState(false);
  const [modalOpen, setModalOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [form, setForm] = useState<SnippetInput>(EMPTY);
  // 变量填充弹窗
  const [varModal, setVarModal] = useState<{ snippet: Snippet; vars: VarDef[] } | null>(null);
  const [varValues, setVarValues] = useState<Record<string, string>>({});
  const modalRef = useRef<HTMLDivElement>(null);
  useFocusTrap(modalRef, modalOpen || !!varModal);

  const load = async () => {
    try {
      setSnippets(await ipc.snippetList());
    } catch {
      setSnippets([]);
    }
  };
  useEffect(() => {
    void load();
    void loadGroups();
  }, []);

  useEffect(() => {
    setSelectedIds((current) =>
      current.filter((id) => snippets.some((snippet) => snippet.id === id))
    );
  }, [snippets]);

  const sections = useMemo(
    () => buildSnippetSections(snippets, groups),
    [snippets, groups]
  );
  const groupNameById = useMemo(
    () => new Map(groups.map((group) => [group.id, group.name])),
    [groups]
  );
  const allSelected =
    snippets.length > 0 && snippets.every((s) => selectedIds.includes(s.id));
  const selectTargetIds = snippets.map((snippet) => snippet.id);

  const openNew = () => {
    setEditingId(null);
    setForm(EMPTY);
    setModalOpen(true);
  };

  const openEdit = (s: Snippet) => {
    setEditingId(s.id);
    setForm({
      title: s.title,
      command: s.command,
      variables: s.variables,
      groupIds: s.groupIds,
    });
    setModalOpen(true);
  };

  const save = async () => {
    if (!form.title || !form.command) {
      toast.warning(tr("snip.needTitleCmd"));
      return;
    }
    try {
      if (editingId) {
        await ipc.snippetUpdate(editingId, form);
      } else {
        await ipc.snippetCreate(form);
      }
      setModalOpen(false);
      void load();
      toast.success(editingId ? tr("snip.updated") : tr("snip.created"));
    } catch (e) {
      toast.error(String(e));
    }
  };

  const send = async (command: string) => {
    const tab =
      selectWorkspaceTargetTab(tabs, activeTabId, terminalRegistry.getFocus()) ??
      tabs.find((t) => t.id === activeTabId);
    if (!tab?.connectionId || !tab.shellId) {
      toast.warning(tr("sftp.noConnectedTab"));
      return;
    }
    try {
      await ipc.terminalWrite(tab.connectionId, tab.shellId, command + "\n");
      scheduleRemoteCommandSync(command, tab.connectionId, tab.shellId);
    } catch (e) {
      toast.error(String(e));
    }
  };

  const insert = async (s: Snippet) => {
    // 扫描命令中的 {{var}} 占位符，存在则弹窗让用户填写变量
    const vars = buildVarDefs(s.command, s.variables);
    if (vars.length > 0) {
      setVarValues(Object.fromEntries(vars.map((v) => [v.name, v.defaultValue])));
      setVarModal({ snippet: s, vars });
      return;
    }
    await send(s.command);
  };

  const applyVars = async () => {
    if (!varModal) return;
    const cmd = applyVariables(varModal.snippet.command, varValues);
    setVarModal(null);
    await send(cmd);
  };

  const toggleSelected = (id: string) => {
    setSelectedIds((current) =>
      current.includes(id)
        ? current.filter((value) => value !== id)
        : [...current, id]
    );
  };

  const toggleSelectAll = () => {
    setSelectedIds(allSelected ? [] : selectTargetIds);
  };

  const exitBatchMode = () => {
    setBatchMode(false);
    setSelectedIds([]);
  };

  const deleteSelected = async () => {
    if (selectedIds.length === 0) return;
    const confirmed = await confirmDialog({
      title: tr("snip.batchDeleteTitle"),
      message: tr("snip.batchDeleteMsg", { n: selectedIds.length }),
      confirmText: tr("common.delete"),
      danger: true,
    });
    if (!confirmed) return;
    try {
      await ipc.snippetDeleteMany(selectedIds);
      setSelectedIds([]);
      await load();
      toast.success(tr("snip.batchDeleted", { n: selectedIds.length }));
    } catch (e) {
      toast.error(String(e));
    }
  };

  const removeFromGroup = async (snippet: Snippet, groupId: string) => {
    try {
      await ipc.snippetUpdate(
        snippet.id,
        snippetInputWithoutGroup(snippet, groupId)
      );
      await load();
      toast.success(
        tr("snip.removedFromGroup", {
          g: groupNameById.get(groupId) ?? groupId,
        })
      );
    } catch (e) {
      toast.error(String(e));
    }
  };

  const removeOne = async (snippet: Snippet) => {
    const confirmed = await confirmDialog({
      title: tr("snip.deleteHint"),
      message: tr("snip.deleteMsg", { n: snippet.title }),
      confirmText: tr("common.delete"),
      danger: true,
    });
    if (!confirmed) return;
    try {
      await ipc.snippetDelete(snippet.id);
      setSelectedIds((current) => current.filter((id) => id !== snippet.id));
      await load();
      toast.success(tr("snip.deleted"));
    } catch (e) {
      toast.error(String(e));
    }
  };

  const toggleFormGroup = (groupId: string) => {
    setForm((current) => {
      const groupIds = current.groupIds ?? [];
      return {
        ...current,
        groupIds: groupIds.includes(groupId)
          ? groupIds.filter((id) => id !== groupId)
          : [...groupIds, groupId],
      };
    });
  };

  return (
    <div className="sn-view">
      <div className="fw-toolbar">
        <span className="fw-toolbar__title">{tr("snip.title")}</span>
        <div className="sn-toolbar__actions">
          {snippets.length > 0 && (
            <button
              className="ds-btn ds-btn--secondary ds-btn--sm"
              type="button"
              onClick={() => (batchMode ? exitBatchMode() : setBatchMode(true))}
            >
              {batchMode ? tr("snip.batchModeOn") : tr("snip.batchModeOff")}
            </button>
          )}
          {snippets.length > 0 && batchMode && (
            <>
              <button
                className="ds-btn ds-btn--secondary ds-btn--sm"
                type="button"
                onClick={toggleSelectAll}
              >
                {allSelected ? tr("snip.clearAll") : tr("snip.selectAll")}
              </button>
              <button
                className="ds-btn ds-btn--danger-subtle ds-btn--sm"
                type="button"
                disabled={selectedIds.length === 0}
                onClick={() => void deleteSelected()}
              >
                <Icon name="trash" size={12} />
                {selectedIds.length > 0
                  ? tr("snip.deleteSelected", { n: selectedIds.length })
                  : tr("snip.deleteSelectedEmpty")}
              </button>
            </>
          )}
          <button
            className="ds-btn ds-btn--brand ds-btn--sm"
            type="button"
            title={tr("snip.newTitle")}
            onClick={openNew}
          >
            <Icon name="plus" size={12} />
            {tr("snip.new")}
          </button>
        </div>
      </div>
      <div className="sn-list">
        {snippets.length === 0 && (
          <div className="fw-empty">
            <span className="fw-empty__icon">
              <Icon name="scroll-text" size={28} />
            </span>
            <div className="fw-empty__title">{tr("snip.empty")}</div>
            <div className="fw-empty__sub">{tr("snip.emptySub")}</div>
          </div>
        )}
        {sections.map((section) => (
          <section className="sn-group" key={section.key}>
            <div className="sn-group__head">
              <span className="sn-group__title">
                {section.groupId ? section.title : tr("session.ungrouped")}
              </span>
              <span className="sn-group__count">{section.snippets.length}</span>
            </div>
            <div className="sn-group__items">
              {section.snippets.map((s) => (
                <div
                  className={
                    "ds-card sn-item" +
                    (selectedIds.includes(s.id) ? " is-selected" : "")
                  }
                  key={`${section.key}-${s.id}`}
                >
                  <div className="sn-item__head">
                    <div className="sn-item__lead">
                      {batchMode ? (
                        <label
                          className="ds-check sn-select"
                          title={tr("snip.select")}
                        >
                          <input
                            type="checkbox"
                            checked={selectedIds.includes(s.id)}
                            onChange={() => toggleSelected(s.id)}
                            aria-label={tr("snip.selectTitle", { t: s.title })}
                          />
                          <span className="ds-check__box" />
                        </label>
                      ) : (
                        <span className="sn-select-placeholder" />
                      )}
                      <span className="sn-item__title">{s.title}</span>
                    </div>
                    <div className="sn-item__actions">
                      <button
                        className="ds-btn ds-btn--secondary ds-btn--sm"
                        type="button"
                        title={tr("snip.runHint")}
                        onClick={() => void insert(s)}
                      >
                        <Icon name="send" size={12} />
                        {tr("snip.send")}
                      </button>
                      <button
                        className="ds-btn ds-btn--tertiary ds-btn--icon"
                        type="button"
                        title={tr("snip.edit")}
                        onClick={() => openEdit(s)}
                      >
                        <Icon name="edit" size={13} />
                      </button>
                      {batchMode && section.groupId && (
                        <button
                          className="ds-btn ds-btn--tertiary ds-btn--icon"
                          type="button"
                          title={tr("snip.removeFromGroupTitle", {
                            g: section.title,
                          })}
                          onClick={() => void removeFromGroup(s, section.groupId!)}
                        >
                          <Icon name="x" size={13} />
                        </button>
                      )}
                      {!batchMode && (
                        <button
                          className="ds-btn ds-btn--danger-subtle ds-btn--icon"
                          type="button"
                          title={tr("snip.delete")}
                          onClick={() => void removeOne(s)}
                        >
                          <Icon name="trash" size={13} />
                        </button>
                      )}
                    </div>
                  </div>
                  <div className="sn-item__cmd">{s.command}</div>
                  {s.groupIds.length > 0 && (
                      <div className="sn-item__groups">
                        <span className="sn-group-tag">
                          {tr("snip.groupsLabel")}
                        </span>
                        {s.groupIds.map((groupId) => (
                          <span className="sn-group-tag" key={groupId}>
                            {groupNameById.get(groupId) ?? groupId}
                          </span>
                        ))}
                      </div>
                  )}
                </div>
              ))}
            </div>
          </section>
        ))}
      </div>

      {modalOpen && (
        <div className="modal-overlay" onClick={() => setModalOpen(false)}>
          <div
            className="modal-card"
            ref={modalRef}
            role="dialog"
            aria-modal="true"
            aria-label={editingId ? tr("snip.editTitle") : tr("snip.newTitle")}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="modal-head">
              <span>{editingId ? tr("snip.editTitle") : tr("snip.newTitle")}</span>
              <button
                className="ds-btn ds-btn--tertiary ds-btn--icon"
                type="button"
                title={tr("common.close")}
                onClick={() => setModalOpen(false)}
              >
                <Icon name="x" size={14} />
              </button>
            </div>
            <div className="form-row">
              <label>{tr("snip.titleLabel")}</label>
              <input
                className="ds-input"
                value={form.title}
                onChange={(e) => setForm({ ...form, title: e.target.value })}
                placeholder={tr("snip.titlePh")}
              />
            </div>
            <div className="form-row">
              <label>{tr("snip.command")}</label>
              <textarea
                className="ds-input sn-form-cmd"
                value={form.command}
                onChange={(e) => setForm({ ...form, command: e.target.value })}
                placeholder={tr("snip.commandPh")}
                rows={4}
              />
            </div>
            <div className="form-row">
              <label>{tr("snip.groups")}</label>
              {groups.length === 0 ? (
                <div className="form-hint">{tr("snip.noGroupsHint")}</div>
              ) : (
                <div className="sn-group-picker">
                  {groups.map((group) => (
                    <label className="ds-check sn-group-choice" key={group.id}>
                      <input
                        type="checkbox"
                        checked={(form.groupIds ?? []).includes(group.id)}
                        onChange={() => toggleFormGroup(group.id)}
                      />
                      <span className="ds-check__box" />
                      <span>{group.name}</span>
                    </label>
                  ))}
                </div>
              )}
              <div className="form-hint">{tr("snip.groupHint")}</div>
            </div>
            <div className="modal-actions">
              <button className="ds-btn ds-btn--secondary" type="button" title={tr("fwd.cancelEdit")} onClick={() => setModalOpen(false)}>{tr("common.cancel")}</button>
              <button className="ds-btn ds-btn--brand" type="button" title={tr("snip.save")} onClick={() => void save()}>{tr("snip.save")}</button>
            </div>
          </div>
        </div>
      )}
      {varModal && (
        <div className="modal-overlay" onClick={() => setVarModal(null)}>
          <div
            className="modal-card"
            ref={modalRef}
            role="dialog"
            aria-modal="true"
            aria-label={`填写变量：${varModal.snippet.title}`}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="modal-head">
              <span>填写变量：{varModal.snippet.title}</span>
              <button
                className="ds-btn ds-btn--tertiary ds-btn--icon"
                type="button"
                title={tr("common.close")}
                onClick={() => setVarModal(null)}
              >
                <Icon name="x" size={14} />
              </button>
            </div>
            <div className="sn-var-preview">{varModal.snippet.command}</div>
            {varModal.vars.map((v) => (
              <div className="form-row" key={v.name}>
                <label>{v.name}</label>
                <input
                  className="ds-input"
                  value={varValues[v.name] ?? ""}
                  onChange={(e) =>
                    setVarValues((prev) => ({ ...prev, [v.name]: e.target.value }))
                  }
                  placeholder={v.defaultValue ? tr("sftp.varDefault", { d: v.defaultValue }) : tr("sftp.varDefaultEmpty")}
                />
              </div>
            ))}
            <div className="modal-actions">
              <button className="ds-btn ds-btn--secondary" type="button" title={tr("snip.cancelInsert")} onClick={() => setVarModal(null)}>{tr("common.cancel")}</button>
              <button className="ds-btn ds-btn--brand" type="button" title={tr("snip.execVars")} onClick={() => void applyVars()}>{tr("snip.send")}</button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
