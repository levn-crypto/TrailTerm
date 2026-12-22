// Embedded into each official plugin. A receipt confirms PTY insertion, not execution.
function createTerminalDelivery(token, origins, notify, tr) {
  const messages = {
    delivered: ['已填入终端，未自动回车', 'Inserted into terminal without pressing Enter'],
    target_closed: ['目标已失效，未发送。请从目标终端重新打开插件', 'Target unavailable. Reopen from the intended terminal.'],
    denied: ['缺少终端填入权限，未发送', 'Not sent. Terminal access denied.'],
    empty: ['没有可填入的内容', 'Nothing to insert.'],
    too_large: ['超过 4096 字符，未发送。请缩小选区或手动复制', 'Not sent. Select up to 4096 characters or copy manually.'],
    failed: ['无法确认投递，请先检查终端内容', 'Delivery unconfirmed. Check the terminal before retrying.'],
  };
  let pending = null;
  function finish(status) {
    if (pending) clearTimeout(pending.timer);
    pending = null;
    notify(tr(...(Object.hasOwn(messages, status) ? messages[status] : messages.failed)), status !== 'delivered');
  }
  window.addEventListener('message', ev => {
    if (!pending || ev.source !== parent || !origins.includes(ev.origin)) return;
    const data = ev.data;
    if (data?.type !== 'trailterm:terminal.inject.result' ||
        data.bridgeToken !== token || data.requestId !== pending.requestId) return;
    finish(data.status);
  });
  return text => {
    if (pending) return notify(tr('正在等待终端回执', 'Waiting for terminal confirmation'));
    if (!text.trim()) return finish('empty');
    if (text.length > 4096) return finish('too_large');
    if (!token || parent === window) return finish('target_closed');
    const requestId = crypto.randomUUID();
    pending = { requestId, timer: setTimeout(() => finish('failed'), 8000) };
    for (const origin of origins) {
      parent.postMessage({ type: 'trailterm:terminal.inject', requestId, bridgeToken: token, text }, origin);
    }
  };
}
