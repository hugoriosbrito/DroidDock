import { useCallback, useEffect, useState } from 'react';
import { Link2, RefreshCw, Sparkles, Unlink, X } from 'lucide-react';
import { ModalSurface } from './dialog';
import { CopyButton, Field, IconButton } from './kit';
import { api } from '../lib/api';
import { useT } from '../lib/i18n';
import type { DetectedAgent, McpStatus, McpTool, NoticeTone } from '../lib/types';

type McpDialogProps = {
  open: boolean;
  onClose: () => void;
  status: McpStatus | null;
  onStatus: (status: McpStatus) => void;
  notify: (tone: NoticeTone, text: string) => void;
};

function needsUpdate(agent: DetectedAgent): boolean {
  return agent.mcpOutdated || agent.skillOutdated;
}

function needsSetup(agent: DetectedAgent): boolean {
  return needsUpdate(agent) || !agent.mcpConnected || !agent.skillInstalled;
}

export function McpDialog({ open, onClose, status, onStatus, notify }: McpDialogProps) {
  const t = useT();
  const [snippet, setSnippet] = useState('');
  const [tools, setTools] = useState<McpTool[]>([]);
  const [agents, setAgents] = useState<DetectedAgent[]>([]);
  const [agentBusy, setAgentBusy] = useState('');
  const [serverBusy, setServerBusy] = useState(false);
  const [port, setPort] = useState('');
  const [token, setToken] = useState('');
  const [query, setQuery] = useState('');
  const [problem, setProblem] = useState('');
  const [movedFrom, setMovedFrom] = useState(0);

  const loadAgents = useCallback(async () => {
    const [nextSnippet, detected] = await Promise.all([api.mcpConfigSnippet(), api.mcpDetectAgents()]);
    setSnippet(nextSnippet);
    setAgents(detected);
  }, []);

  const load = useCallback(async () => {
    setProblem('');
    try {
      const [next, nextTools] = await Promise.all([api.mcpStatus(), api.mcpListTools(), loadAgents()]);
      onStatus(next);
      setPort(String(next.port));
      setToken(next.token ?? '');
      setTools(nextTools);
    } catch (error) {
      setProblem(t('Could not read the MCP server. {error}', { error: String(error) }));
    }
  }, [loadAgents, onStatus, t]);

  useEffect(() => {
    if (open) void load();
    else setMovedFrom(0);
  }, [open, load]);

  const running = status?.running ?? false;
  const wanted = Number(port);
  const portValid = Number.isInteger(wanted) && wanted >= 1024 && wanted <= 65535;

  const toggleServer = async () => {
    setServerBusy(true);
    setProblem('');
    try {
      const next = running ? await api.mcpStop() : await api.mcpStart(wanted, token.trim() || undefined);
      onStatus(next);
      setPort(String(next.port));
      setMovedFrom(!running && next.port !== wanted ? wanted : 0);
      await loadAgents();
    } catch (error) {
      setProblem(t('The server did not change. {error}', { error: String(error) }));
    } finally {
      setServerBusy(false);
    }
  };

  const onAgent = async (busyKey: string, run: () => Promise<{ agent: DetectedAgent; message: string }>) => {
    setAgentBusy(busyKey);
    try {
      const result = await run();
      setAgents((current) => current.map((item) => (item.id === result.agent.id ? result.agent : item)));
      notify('success', result.message);
    } catch (error) {
      notify('error', String(error));
    } finally {
      setAgentBusy('');
    }
  };

  const detected = agents.filter((agent) => agent.detected);
  const pending = detected.filter(needsSetup);
  const outdated = detected.filter(needsUpdate);

  const setUpPending = async () => {
    setAgentBusy('__all__');
    let done = 0;
    for (const agent of pending) {
      try {
        await api.mcpConnectAgent(agent.id, true);
        done += 1;
      } catch (error) {
        notify('error', t('Could not set up {name}. {error}', { name: agent.name, error: String(error) }));
      }
    }
    await loadAgents().catch((error) => notify('error', String(error)));
    if (done > 0) notify('success', t('{n} agents configured (MCP + skill).', { n: done }));
    setAgentBusy('');
  };

  const endpoint = status?.endpoint ?? '';
  const needle = query.trim().toLowerCase();
  const shownTools = needle
    ? tools.filter((tool) => `${tool.name} ${tool.description}`.toLowerCase().includes(needle))
    : tools;

  return (
    <ModalSurface open={open} onClose={onClose} ariaLabel={t('MCP server')} className="palette mcp-dialog">
      <div className="mcp-head">
        <div className="mcp-head-title">
          <h2>{t('MCP server')}</h2>
          <span className={running ? 'mcp-state on' : 'mcp-state'}>{running ? t('Running') : t('Off')}</span>
          {running ? <span className="mcp-meta-pill tabular">{t('Total calls {n}', { n: status?.requests ?? 0 })}</span> : null}
          {running ? <span className="mcp-meta-pill">{status?.token ? t('Token required') : t('No token')}</span> : null}
        </div>
        <IconButton size="sm" tip={t('Close (Esc)')} aria-label={t('Close')} onClick={onClose}>
          <X size={14} />
        </IconButton>
      </div>

      {endpoint ? (
        <div className="mcp-url">
          <span className="mono">{endpoint}</span>
          <CopyButton size="sm" value={endpoint} tip={t('Copy URL')} />
        </div>
      ) : null}

      {problem ? (
        <p className="mcp-notice danger" role="alert">
          {problem}
        </p>
      ) : null}
      {movedFrom ? (
        <p className="mcp-notice warn" role="status">
          {t('Port {from} was busy, so the server moved to {to}. Update the connected agents.', {
            from: movedFrom,
            to: status?.port ?? ''
          })}
        </p>
      ) : null}
      {!running && detected.some((agent) => agent.mcpConnected) ? (
        <p className="mcp-notice warn" role="status">
          {t('The server is off. Connected agents cannot use DroidDock until you start it.')}
        </p>
      ) : null}

      <div className="mcp-config">
        <Field label={t('Port')} className="mcp-port-field">
          <input
            type="number"
            min={1024}
            max={65535}
            value={port}
            disabled={running}
            aria-invalid={!running && port !== '' && !portValid ? true : undefined}
            onChange={(event) => setPort(event.target.value)}
          />
        </Field>
        <Field label={t('Bearer token (optional)')} className="mcp-token-field">
          <div className="mcp-token-row">
            <input
              type="text"
              className="mono"
              value={token}
              disabled={running}
              placeholder={t('empty = no auth')}
              onChange={(event) => setToken(event.target.value)}
            />
            <button
              type="button"
              className="emu-btn"
              disabled={running}
              onClick={() => setToken(crypto.randomUUID().replace(/-/g, ''))}
            >
              {t('Generate')}
            </button>
          </div>
        </Field>
      </div>
      {!running && port !== '' && !portValid ? (
        <p className="mcp-notice danger">{t('Use a port from 1024 to 65535.')}</p>
      ) : null}

      <div className="mcp-actions">
        <button
          type="button"
          className={running ? 'emu-btn danger' : 'emu-btn primary'}
          disabled={serverBusy || !status || (!running && !portValid)}
          onClick={() => void toggleServer()}
        >
          {running ? t('Stop server') : t('Start server')}
        </button>
        <CopyButton value={snippet} label={t('Copy snippet')} />
        <button type="button" className="emu-btn ghost" onClick={() => void load()}>
          <RefreshCw size={13} /> {t('Reload')}
        </button>
      </div>

      {status && status.errors.length > 0 ? (
        <details className="mcp-errors">
          <summary className="vw-subhead">{t('Recent errors ({n})', { n: status.errors.length })}</summary>
          <ul className="mono">
            {status.errors.slice(-5).map((entry, index) => (
              <li key={`${index}-${entry}`}>{entry}</li>
            ))}
          </ul>
        </details>
      ) : null}

      <section className="mcp-agents-section" aria-label={t('Detected agents')}>
        <div className="mcp-agents-head">
          <span className="palette-group">{t('Detected agents ({n})', { n: detected.length })}</span>
          {pending.length > 0 ? (
            <button
              type="button"
              className="emu-btn sm primary"
              disabled={Boolean(agentBusy)}
              onClick={() => void setUpPending()}
            >
              <Link2 size={12} /> {outdated.length > 0 ? t('Update all') : t('Connect all')}
            </button>
          ) : null}
        </div>

        {detected.length === 0 ? (
          <p className="vw-note">
            {t('No supported agent found on this PC. Install Claude Code, Claude Desktop, Codex or Cursor, then reload.')}
          </p>
        ) : (
          <div className="mcp-agents-list">
            {detected.map((agent) => {
              const busy = agentBusy === '__all__' || agentBusy === agent.id;
              return (
                <div className="mcp-agent-row" key={agent.id} data-tip={agent.configPath}>
                  <div className="mcp-agent-info">
                    <b>{agent.name}</b>
                    <div className="mcp-agent-badges">
                      <span
                        className={`mcp-agent-tag${agent.mcpOutdated ? ' warn' : agent.mcpConnected ? ' on' : ''}`}
                      >
                        {agent.mcpOutdated
                          ? t('Old address')
                          : agent.mcpConnected
                            ? t('MCP connected')
                            : t('MCP off')}
                      </span>
                      <span
                        className={`mcp-agent-tag${agent.skillOutdated ? ' warn' : agent.skillInstalled ? ' on' : ''}`}
                      >
                        {agent.skillOutdated
                          ? t('Old skill')
                          : agent.skillInstalled
                            ? t('Skill installed')
                            : t('No skill')}
                      </span>
                    </div>
                    {agent.id === 'claude-desktop' && agent.mcpConnected ? (
                      <small className="mcp-agent-note">
                        {t('Restart Claude Desktop once. DroidDock must stay open with the server on.')}
                      </small>
                    ) : null}
                  </div>
                  <div className="mcp-agent-actions">
                    {needsSetup(agent) ? (
                      <button
                        type="button"
                        className="emu-btn sm"
                        disabled={busy}
                        onClick={() => void onAgent(agent.id, () => api.mcpConnectAgent(agent.id, true))}
                      >
                        <Link2 size={12} /> {needsUpdate(agent) ? t('Update') : t('Connect')}
                      </button>
                    ) : null}
                    {!agent.skillInstalled && !agent.mcpConnected ? (
                      <button
                        type="button"
                        className="emu-btn sm ghost"
                        disabled={busy}
                        data-tip={t('Install only the DroidDock skill ({path})', { path: agent.skillPath })}
                        onClick={() => void onAgent(agent.id, () => api.mcpInstallAgentSkill(agent.id))}
                      >
                        <Sparkles size={12} /> {t('Skill only')}
                      </button>
                    ) : null}
                    {agent.mcpConnected ? (
                      <IconButton
                        size="sm"
                        tone="danger"
                        disabled={busy}
                        tip={t('Disconnect {name}', { name: agent.name })}
                        aria-label={t('Disconnect {name}', { name: agent.name })}
                        onClick={() => void onAgent(agent.id, () => api.mcpDisconnectAgent(agent.id, true))}
                      >
                        <Unlink size={13} />
                      </IconButton>
                    ) : null}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      <details className="mcp-snippet-fold">
        <summary className="vw-subhead">{t('Manual JSON configuration')}</summary>
        <pre className="mono mcp-snippet">{snippet || t('Snippet unavailable.')}</pre>
      </details>

      <div className="mcp-tools-section">
        <div className="mcp-tools-head">
          <span className="palette-group">{t('Tools ({n})', { n: tools.length })}</span>
          <input
            type="search"
            className="mcp-tools-search"
            value={query}
            placeholder={t('Filter tools…')}
            aria-label={t('Filter tools…')}
            onChange={(event) => setQuery(event.target.value)}
          />
        </div>
        <div className="mcp-tools-list">
          {shownTools.map((tool) => (
            <div className="mcp-tool-row" key={tool.name}>
              <b className="mono">{tool.name}</b>
              <small>{tool.description}</small>
            </div>
          ))}
          {needle && shownTools.length === 0 ? <p className="vw-note">{t('No tool matches {query}.', { query })}</p> : null}
        </div>
      </div>
    </ModalSurface>
  );
}
