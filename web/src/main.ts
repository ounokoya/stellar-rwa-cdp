import { contract, rpc, Asset, Operation, TransactionBuilder, BASE_FEE } from "@stellar/stellar-sdk";
import { isConnected, requestAccess, signTransaction, getNetwork } from "@stellar/varial-sdk";

/** Written by scripts/deploy.sh into web/public/config.json. */
type Config = {
  rpcUrl: string;
  networkPassphrase: string;
  tbillAsset: string; // CODE:ISSUER
  tbill: string;
  feed: string;
  rusd: string;
  pool: string;
  vault: string;
};

// Same constants as contracts/vault (Liquity v1 values).
const UNIT = 10_000_000n; // 7 decimals
const MCR = 1.1;
const FEE = 0.005; // borrowing and redemption fee
const RESERVE = 200; // liquidation reserve, rUSD
const MIN_NET_DEBT = 1_800;
const MAX_REDEEM_TROVES = 10;
const PRICE_TIMEOUT_S = 4 * 3600;
const EXPLORER = "https://stellar.expert/explorer/testnet";

// The contract clients expose one method per contract function, built from the on-chain spec.
// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Dyn = contract.Client & Record<string, (args?: object) => Promise<contract.AssembledTransaction<any>>>;
type Trove = { owner: string; coll: number; debt: number; ratio?: number };

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
let cfg: Config;
let me: string | undefined;
let c: { vault: Dyn; rusd: Dyn; tbill: Dyn; pool: Dyn; feed: Dyn };

/** Last values read from the contracts; every preview is computed from them. */
const st = {
  price: NaN, // USD per TBILL
  stale: false,
  troves: [] as Trove[],
  poolTotal: 0,
  wallet: { tbill: undefined as number | undefined, rusd: 0 }, // tbill undefined = no trustline
  trove: undefined as Trove | undefined,
  dep: 0,
  gains: 0,
  surplus: 0,
};

// ---------- formatting ----------

const num = (v: bigint) => Number(v) / Number(UNIT);
const f = (n: number, d = 2) => n.toLocaleString("en-US", { minimumFractionDigits: d, maximumFractionDigits: d });
const usd = (n: number) => "$" + f(n);
const pct = (r: number) => (r > 1e6 ? "∞" : `${f(r * 100, 1)} %`);
const tone = (r: number) => (r < MCR ? "bad" : r < 1.5 ? "warn" : "ok");
const short = (a: string) => `${a.slice(0, 4)}…${a.slice(-4)}`;

function toUnits(s: string): bigint {
  const [i, d = ""] = s.trim().replace(/,/g, "").split(".");
  return BigInt(i || "0") * UNIT + BigInt((d + "0000000").slice(0, 7));
}
/** Parses a typed amount; NaN when empty or not a number. */
function parse(s: string): number {
  const t = s.trim().replace(/,/g, "");
  return t === "" || !/^\d*\.?\d*$/.test(t) ? NaN : Number(t);
}

function gauge(el: HTMLElement, ratio: number | undefined, label = "Collateral ratio") {
  const has = ratio !== undefined && isFinite(ratio) && ratio > 0;
  const pos = has ? Math.max(0, Math.min(1, (ratio! * 100 - 100) / 150)) * 100 : 0;
  el.innerHTML = `<div class="head"><span>${label}</span><b class="${has ? tone(ratio!) : ""}">${has ? pct(ratio!) : "–"}</b></div>
    <div class="track${has ? "" : " off"}">${has ? `<i class="cursor" style="left:${pos}%"></i>` : ""}</div>
    <span class="mark">110 % liquidation</span>`;
}

// ---------- toasts ----------

function toast(kind: "pending" | "ok" | "bad", title: string, html = "", ms = kind === "bad" ? 0 : 6000) {
  const t = document.createElement("div");
  t.className = `toast ${kind}`;
  t.innerHTML = `<b>${title}</b><span>${html}</span><button aria-label="Close">×</button>`;
  t.querySelector("button")!.onclick = () => t.remove();
  $("toasts").prepend(t);
  if (ms) setTimeout(() => t.remove(), ms);
  return t;
}

/** Turns a contract panic or wallet error into a sentence. */
function explain(e: unknown): string {
  const m = String((e as Error)?.message ?? e);
  const known: [RegExp, string][] = [
    [/ICR below MCR/, "The ratio would fall under 110 %."],
    [/net debt below minimum/, "The net debt must stay at least 1,800 rUSD."],
    [/not enough collateral/, "Not enough collateral in the trove."],
    [/stale price/, "The TBILL price is older than 4 hours: actions are paused until it is updated."],
    [/undercollateralized trove/, "Withdrawals are paused while a trove is under 110 %."],
    [/nothing to redeem/, "No trove can be redeemed right now."],
    [/trove exists/, "This wallet already has a trove."],
    [/only one trove/, "The last trove cannot be closed or liquidated."],
    [/trove not liquidatable/, "This trove is above 110 %: it cannot be liquidated."],
    [/no surplus/, "No surplus to claim."],
    [/insufficient balance|balance is not sufficient|#10\b/, "Not enough balance in your wallet."],
    [/trustline|#13\b/, "Your wallet has no TBILL trustline."],
    [/declined|rejected|denied/i, "You declined the request in your wallet."],
  ];
  for (const [re, text] of known) if (re.test(m)) return text;
  return m.length > 180 ? m.slice(0, 180) + "…" : m;
}

// ---------- chain ----------

async function clients(publicKey?: string) {
  const base = {
    rpcUrl: cfg.rpcUrl,
    networkPassphrase: cfg.networkPassphrase,
    publicKey,
    signTransaction: async (xdr: string, opts?: { networkPassphrase?: string; address?: string }) => {
      const r = await signTransaction(xdr, {
        networkPassphrase: cfg.networkPassphrase,
        address: opts?.address ?? publicKey,
      });
      if (r.error) throw new Error(r.error.message);
      return { signedTxXdr: r.signedTxXdr, signerAddress: r.signerAddress };
    },
  };
  const from = (contractId: string) => contract.Client.from({ ...base, contractId }) as Promise<Dyn>;
  const [vault, rusd, pool, feed] = await Promise.all([from(cfg.vault), from(cfg.rusd), from(cfg.pool), from(cfg.feed)]);
  // TBILL is a Stellar Asset Contract (no Wasm spec on chain): it speaks the same SEP-41
  // interface as rUSD, so we reuse rUSD's spec.
  const tbill = new contract.Client(rusd.spec, { ...base, contractId: cfg.tbill }) as Dyn;
  return { vault, rusd, pool, feed, tbill };
}

async function read<T>(client: Dyn, fn: string, args?: object): Promise<T> {
  return (await client[fn](args)).result as T;
}

let busy = false;
/** Simulates, asks the wallet to sign, sends, then refreshes. `btn` shows the progress. */
async function send(client: Dyn, fn: string, args: object, label: string, btn?: HTMLButtonElement) {
  if (busy) return;
  busy = true;
  const text = btn?.textContent;
  if (btn) {
    btn.classList.add("loading");
    btn.disabled = true;
    btn.textContent = "Signing…";
  }
  const wait = toast("pending", "Waiting for signature", `Confirm “${label}” in your wallet.`, 0);
  try {
    const tx = await client[fn](args);
    const sent = await tx.signAndSend();
    const hash = sent.sendTransactionResponse?.hash;
    toast("ok", `${label}: done`, hash ? `Tx ${short(hash)} · <a href="${EXPLORER}/tx/${hash}" target="_blank" rel="noopener">View on stellar.expert ↗</a>` : "");
    document.querySelectorAll<HTMLInputElement>(".panel input").forEach((i) => (i.value = ""));
  } catch (e) {
    toast("bad", `${label}: failed`, explain(e));
  } finally {
    wait.remove();
    busy = false;
    if (btn) {
      btn.classList.remove("loading");
      btn.textContent = text ?? "";
    }
    await refresh().catch(() => {});
  }
}

// ---------- reading state ----------

async function refresh() {
  const price = await read<{ price: bigint; timestamp: bigint } | undefined>(c.feed, "lastprice", {
    asset: { tag: "Stellar", values: [cfg.tbill] },
  });
  const [totals, poolTotal, owners] = await Promise.all([
    read<Record<string, bigint>>(c.vault, "totals"),
    read<bigint>(c.pool, "total"),
    read<string[]>(c.vault, "sorted", { start: 0, n: 200 }),
  ]);
  const tcr = await read<bigint>(c.vault, "tcr").catch(() => undefined);
  st.price = price ? Number(price.price) / 1e14 : NaN;
  st.stale = !price || Date.now() / 1000 - Number(price.timestamp) > PRICE_TIMEOUT_S;
  st.poolTotal = num(poolTotal);
  st.troves = await Promise.all(
    owners.map(async (owner) => {
      const t = await read<{ coll: bigint; debt: bigint }>(c.vault, "trove", { owner });
      // The vault refuses ratios when the price is older than 4 hours.
      const icr = await read<bigint>(c.vault, "icr", { owner }).catch(() => undefined);
      return { owner, coll: num(t.coll), debt: num(t.debt), ratio: icr === undefined ? undefined : Number(icr) / 10_000 };
    }),
  );

  const coll = num(totals.active_coll + totals.default_coll);
  const debt = num(totals.active_debt + totals.default_debt);
  $("s-price").textContent = price ? usd(st.price) : "–";
  $("s-price-sub").innerHTML = price
    ? `Updated ${new Date(Number(price.timestamp) * 1000).toISOString().slice(11, 16)} UTC${st.stale ? ' · <span class="warn">stale</span>' : ""}`
    : "No price yet";
  $("s-coll").textContent = f(coll);
  $("s-coll-sub").textContent = isFinite(st.price) ? `TBILL · ≈ ${usd(coll * st.price)}` : "TBILL";
  $("s-debt").textContent = f(debt);
  $("s-debt-sub").textContent = `Across ${st.troves.length} trove${st.troves.length === 1 ? "" : "s"}`;
  $("s-tcr").textContent = tcr === undefined || debt === 0 ? "–" : pct(Number(tcr) / 10_000);
  $("s-pool").textContent = f(st.poolTotal);

  if (me) {
    const [tb, ru, dep, gains, surplus] = await Promise.all([
      read<bigint>(c.tbill, "balance", { id: me }).catch(() => undefined), // fails without a trustline
      read<bigint>(c.rusd, "balance", { id: me }),
      read<bigint>(c.pool, "deposit_of", { owner: me }),
      read<bigint>(c.pool, "gains_of", { owner: me }),
      read<bigint>(c.vault, "surplus_of", { owner: me }),
    ]);
    st.wallet = { tbill: tb === undefined ? undefined : num(tb), rusd: num(ru) };
    st.dep = num(dep);
    st.gains = num(gains);
    st.surplus = num(surplus);
    st.trove = st.troves.find((t) => t.owner === me);
  }
  render();
}

// ---------- rendering ----------

function render() {
  renderTroves();
  renderPosition();
  const connected = !!me;
  $("empty").hidden = connected;
  const tab = document.querySelector<HTMLElement>(".tabs .active")!.dataset.tab;
  $("p-open").hidden = !connected || tab !== "trove" || !!st.trove;
  $("p-manage").hidden = !connected || tab !== "trove" || !st.trove;
  $("p-pool").hidden = !connected || tab !== "pool";
  $("p-redeem").hidden = !connected || tab !== "redeem";
  if (!connected) return;
  renderManage();
  renderPool();
  previewAll();
}

function renderTroves() {
  const rows = st.troves.map((t) => {
    const you = t.owner === me;
    const liq = t.ratio !== undefined && t.ratio < MCR;
    const ratio = t.ratio === undefined ? '<span class="badge muted">Stale price</span>' : pct(t.ratio);
    return `<tr class="${you ? "you" : ""} ${liq ? "liq" : ""}">
      <td class="owner" title="${t.owner}">${short(t.owner)}${you ? '<span class="badge you">You</span>' : ""}${liq ? '<span class="badge bad">Liquidatable</span>' : ""}</td>
      <td class="num">${f(t.coll)}</td><td class="num">${f(t.debt)}</td>
      <td class="num ratio ${t.ratio === undefined ? "" : tone(t.ratio)}">${ratio}</td>
      <td class="act">${liq && me ? `<button class="btn danger" data-liquidate="${t.owner}">Liquidate</button>` : ""}</td></tr>`;
  });
  $("troves").innerHTML = rows.join("") || `<tr><td colspan="5" class="muted">No trove yet.</td></tr>`;
}

function renderPosition() {
  const set = (id: string, text: string, cls = "") => {
    $(id).textContent = text;
    $(id).className = cls;
  };
  $("y-note").hidden = !!me;
  $("trust").hidden = !me || st.wallet.tbill !== undefined;
  $("claim-surplus").hidden = !me || st.surplus <= 0;
  if (!me) return;
  set("y-tbill", st.wallet.tbill === undefined ? "No trustline" : f(st.wallet.tbill), st.wallet.tbill === undefined ? "warn" : "");
  set("y-rusd", f(st.wallet.rusd));
  set("y-trove", st.trove ? `${f(st.trove.coll)} TBILL` : "None", st.trove ? "" : "muted");
  const r = st.trove?.ratio;
  set("y-ratio", r === undefined ? "–" : pct(r), r === undefined ? "" : tone(r));
  set("y-dep", f(st.dep));
  set("y-gains", f(st.gains, 4));
  set("y-surplus", f(st.surplus, 4), st.surplus > 0 ? "cyan" : "");
  $("wallet-bal").textContent = `${f(st.wallet.rusd)} rUSD`;
}

function renderManage() {
  const t = st.trove;
  if (!t) return;
  const r = t.ratio;
  const badge = $("m-badge");
  badge.className = `badge ${r === undefined ? "muted" : tone(r)}`;
  badge.textContent = r === undefined ? "Stale price" : r < MCR ? "Liquidatable" : r < 1.5 ? "At risk" : "Healthy";
  $("m-coll").textContent = f(t.coll);
  $("m-coll-sub").textContent = isFinite(st.price) ? `TBILL · ≈ ${usd(t.coll * st.price)}` : "TBILL";
  $("m-debt").textContent = f(t.debt);
  $("m-liq").textContent = usd((MCR * t.debt) / t.coll);
  $("m-liq-sub").textContent = isFinite(st.price) ? `TBILL now ${usd(st.price)}` : "";
  gauge($("m-gauge"), r);
  $("close-text").textContent = `Repay ${f(t.debt - RESERVE)} rUSD (debt minus the 200 reserve) and get ${f(t.coll)} TBILL back.`;
}

function renderPool() {
  $("sp-dep").textContent = f(st.dep);
  $("sp-share").textContent = st.poolTotal > 0 ? `rUSD · ${f((st.dep / st.poolTotal) * 100, 1)} % of the pool` : "rUSD";
  $("sp-gains").textContent = f(st.gains, 4);
  $("sp-total").textContent = f(st.poolTotal);
  $("sp-paused").hidden = !poolPaused();
}

const poolPaused = () => st.troves.some((t) => t.ratio !== undefined && t.ratio < MCR);

// ---------- live previews (read-only maths, same rules as the vault) ----------

type Check = { ok: boolean; error?: string; field?: HTMLElement };

/** Sets the help line of a field, its error state and the form's submit button. */
function finish(form: HTMLElement, check: Check, empty: boolean) {
  form.querySelectorAll(".field").forEach((el) => el.classList.toggle("invalid", el === check.field && !!check.error));
  form.querySelector("[data-error]")!.textContent = empty ? "" : (check.error ?? "");
  form.querySelector<HTMLButtonElement>("[data-submit]")!.disabled = empty || !check.ok || busy;
}

function help(form: HTMLElement, name: string, text: string) {
  form.querySelector(`[data-help="${name}"]`)!.textContent = text;
}

function previewOpen() {
  const form = $("p-open");
  const coll = parse((form.querySelector("[name=coll]") as HTMLInputElement).value);
  const amount = parse((form.querySelector("[name=amount]") as HTMLInputElement).value);
  const wallet = st.wallet.tbill;
  help(form, "coll", `${isFinite(coll) && isFinite(st.price) ? "≈ " + usd(coll * st.price) + " · " : ""}wallet ${wallet === undefined ? "no trustline" : f(wallet) + " TBILL"}`);
  help(form, "amount", `Minimum net debt ${f(MIN_NET_DEBT, 0)} rUSD`);
  const out = (k: string, v: string) => (form.querySelector(`[data-o="${k}"]`)!.textContent = v);
  const fee = amount * FEE;
  const debt = amount + fee + RESERVE;
  const ratio = (coll * st.price) / debt;
  const ready = coll > 0 && amount > 0;
  out("fee", ready ? `${f(fee)} rUSD` : "–");
  out("debt", ready ? `${f(debt)} rUSD` : "–");
  out("liq", ready ? usd((MCR * debt) / coll) : "–");
  gauge(form.querySelector("[data-gauge]")!, ready ? ratio : undefined);
  const [fc, fa] = form.querySelectorAll<HTMLElement>(".field");
  let check: Check = { ok: ready };
  if (wallet === undefined) check = { ok: false, error: "Add the TBILL trustline first (Your position).", field: fc };
  else if (coll > wallet) check = { ok: false, error: "Not enough TBILL in your wallet.", field: fc };
  else if (amount > 0 && amount + fee < MIN_NET_DEBT) check = { ok: false, error: `Borrow at least ${f(MIN_NET_DEBT / (1 + FEE))} rUSD (minimum net debt 1,800).`, field: fa };
  else if (ready && ratio < MCR) check = { ok: false, error: `Ratio would be ${pct(ratio)}: below 110 %.`, field: fa };
  else if (st.stale) check = { ok: false, error: "The TBILL price is older than 4 hours: actions are paused." };
  finish(form, check, !(isFinite(coll) || isFinite(amount)));
}

function mode(form: HTMLElement) {
  return form.querySelector<HTMLElement>(".seg .active")!.dataset.mode!;
}

function previewColl() {
  const form = $("f-coll");
  const t = st.trove;
  if (!t) return;
  const m = mode(form);
  const amount = parse((form.querySelector("input") as HTMLInputElement).value);
  const add = m === "add_coll";
  const coll = t.coll + (add ? amount : -amount);
  const ratio = (coll * st.price) / t.debt;
  const wallet = st.wallet.tbill ?? 0;
  help(form, "amount", amount > 0 ? `New ratio ${pct(ratio)} · ${add ? `wallet ${f(wallet)} TBILL` : `in trove ${f(t.coll)} TBILL`}` : add ? `Wallet ${f(wallet)} TBILL` : `In trove ${f(t.coll)} TBILL`);
  const field = form.querySelector<HTMLElement>(".field")!;
  let check: Check = { ok: amount > 0 };
  if (add && amount > wallet) check = { ok: false, error: "Not enough TBILL in your wallet.", field };
  else if (!add && coll < 0) check = { ok: false, error: "Not enough collateral in the trove.", field };
  else if (!add && amount > 0 && ratio < MCR) check = { ok: false, error: `Ratio would be ${pct(ratio)}: below 110 %.`, field };
  else if (st.stale) check = { ok: false, error: "The TBILL price is older than 4 hours: actions are paused." };
  finish(form, check, !isFinite(amount));
}

function previewDebt() {
  const form = $("f-debt");
  const t = st.trove;
  if (!t) return;
  const borrow = mode(form) === "borrow";
  const amount = parse((form.querySelector("input") as HTMLInputElement).value);
  const debt = borrow ? t.debt + amount * (1 + FEE) : t.debt - amount;
  const ratio = (t.coll * st.price) / debt;
  help(form, "amount", amount > 0 ? `New debt ${f(debt)} · new ratio ${pct(ratio)}${borrow ? ` · fee ${f(amount * FEE)}` : ""}` : borrow ? "Fee 0.5 %, added to the debt" : `Wallet ${f(st.wallet.rusd)} rUSD`);
  const field = form.querySelector<HTMLElement>(".field")!;
  let check: Check = { ok: amount > 0 };
  if (!borrow && amount > st.wallet.rusd) check = { ok: false, error: "Not enough rUSD in your wallet.", field };
  else if (!borrow && debt - RESERVE < MIN_NET_DEBT) check = { ok: false, error: `The net debt must stay at least 1,800 rUSD: repay at most ${f(t.debt - RESERVE - MIN_NET_DEBT)}, or close the trove.`, field };
  else if (borrow && amount > 0 && ratio < MCR) check = { ok: false, error: `Ratio would be ${pct(ratio)}: below 110 %.`, field };
  else if (st.stale) check = { ok: false, error: "The TBILL price is older than 4 hours: actions are paused." };
  finish(form, check, !isFinite(amount));
}

function previewPool() {
  const form = $("p-pool");
  const deposit = mode(form) === "sp_deposit";
  const amount = parse((form.querySelector("input") as HTMLInputElement).value);
  help(form, "amount", deposit ? `Wallet ${f(st.wallet.rusd)} rUSD` : `Deposited ${f(st.dep)} rUSD`);
  const field = form.querySelector<HTMLElement>(".field")!;
  let check: Check = { ok: amount > 0 };
  if (deposit && amount > st.wallet.rusd) check = { ok: false, error: "Not enough rUSD in your wallet.", field };
  else if (!deposit && poolPaused()) check = { ok: false, error: "Withdrawals are paused while a trove is under 110 %." };
  else if (!deposit && amount > st.dep) check = { ok: false, error: "More than your deposit.", field };
  finish(form, check, !isFinite(amount));
  $("sp-claim").toggleAttribute("disabled", st.gains <= 0 || busy);
}

function previewRedeem() {
  const form = $("p-redeem");
  const amount = parse((form.querySelector("input") as HTMLInputElement).value);
  help(form, "amount", `Wallet ${f(st.wallet.rusd)} rUSD`);
  const out = (k: string, v: string) => (form.querySelector(`[data-o="${k}"]`)!.textContent = v);
  // Walk the list like the vault: lowest ratio first, skip troves under 110 %, at most 10.
  let left = amount > 0 ? amount : 0;
  let used = 0;
  for (const t of st.troves) {
    if (left <= 0 || used >= MAX_REDEEM_TROVES) break;
    if (t.ratio === undefined || t.ratio < MCR) continue;
    const full = t.debt - RESERVE;
    const take = left >= full ? full : Math.min(left, full - MIN_NET_DEBT);
    if (take <= 0) continue;
    left -= take;
    used++;
  }
  const redeemed = (amount > 0 ? amount : 0) - left;
  const tbill = redeemed / st.price;
  out("price", isFinite(st.price) ? usd(st.price) : "–");
  out("fee", amount > 0 ? `${f(tbill * FEE, 4)} TBILL` : "–");
  out("from", amount > 0 ? `${used} trove${used === 1 ? "" : "s"} (lowest ratio first)` : "–");
  out("get", amount > 0 ? `${f(tbill * (1 - FEE), 4)} TBILL` : "–");
  const field = form.querySelector<HTMLElement>(".field")!;
  let check: Check = { ok: amount > 0 && redeemed > 0 };
  if (amount > st.wallet.rusd) check = { ok: false, error: "Not enough rUSD in your wallet.", field };
  else if (st.wallet.tbill === undefined) check = { ok: false, error: "Add the TBILL trustline first to receive TBILL." };
  else if (amount > 0 && redeemed <= 0) check = { ok: false, error: "No trove can be redeemed right now.", field };
  else if (amount > 0 && left > 0) check = { ok: true, error: `Only ${f(redeemed)} rUSD can be redeemed now; the rest stays in your wallet.` };
  else if (st.stale) check = { ok: false, error: "The TBILL price is older than 4 hours: actions are paused." };
  finish(form, check, !isFinite(amount));
}

function previewAll() {
  if (!me) return;
  if (st.trove) {
    previewColl();
    previewDebt();
  } else previewOpen();
  previewPool();
  previewRedeem();
}

// ---------- actions ----------

/** A classic Stellar account must trust TBILL before it can hold it. */
async function addTrustline() {
  if (!me) return;
  const btn = $<HTMLButtonElement>("trust");
  btn.classList.add("loading");
  btn.disabled = true;
  const wait = toast("pending", "Waiting for signature", "Confirm the TBILL trustline in your wallet.", 0);
  try {
    const [code, issuer] = cfg.tbillAsset.split(":");
    const server = new rpc.Server(cfg.rpcUrl);
    const account = await server.getAccount(me);
    const tx = new TransactionBuilder(account, { fee: BASE_FEE, networkPassphrase: cfg.networkPassphrase })
      .addOperation(Operation.changeTrust({ asset: new Asset(code, issuer) }))
      .setTimeout(120)
      .build();
    const r = await signTransaction(tx.toXDR(), { networkPassphrase: cfg.networkPassphrase, address: me });
    if (r.error) throw new Error(r.error.message);
    const sent = await server.sendTransaction(TransactionBuilder.fromXDR(r.signedTxXdr, cfg.networkPassphrase));
    if (sent.status === "ERROR") throw new Error("the network refused the transaction");
    toast("ok", "TBILL trustline added", `Tx ${short(sent.hash)} · <a href="${EXPLORER}/tx/${sent.hash}" target="_blank" rel="noopener">View on stellar.expert ↗</a>`);
    await new Promise((res) => setTimeout(res, 6000)); // let the ledger close
  } catch (e) {
    toast("bad", "Trustline: failed", explain(e));
  } finally {
    wait.remove();
    btn.classList.remove("loading");
    btn.disabled = false;
    await refresh().catch(() => {});
  }
}

const WALLET_URL = "https://varialwallet.com/";

async function connect() {
  const buttons = [$<HTMLButtonElement>("connect"), document.querySelector<HTMLButtonElement>("[data-connect]")!];
  buttons.forEach((b) => {
    b.disabled = true;
    b.textContent = "Connecting…";
  });
  try {
    // Without the extension, requestAccess never answers: check first (isConnected gives up after 2 s).
    const ext = await isConnected();
    if (!ext.isConnected) {
      toast("bad", "No Stellar wallet found", `Install the <a href="${WALLET_URL}" target="_blank" rel="noopener">Varial wallet</a> (formerly Freighter) in this browser, set it to testnet, then reload the page.`);
      return;
    }
    const a = await requestAccess();
    if (a.error) return void toast("bad", "Wallet not connected", explain(a.error.message));
    const n = await getNetwork();
    if (n.networkPassphrase !== cfg.networkPassphrase) toast("bad", "Wrong network", `Your wallet is on ${n.network}: switch it to testnet.`);
    me = a.address;
    $("connect").hidden = true;
    $("wallet").hidden = false;
    $("wallet-addr").textContent = short(me);
    c = await clients(me);
    await refresh();
  } finally {
    buttons.forEach((b) => {
      b.disabled = false;
      b.textContent = "Connect wallet";
    });
  }
}

function submit(form: HTMLElement) {
  if (!me) return;
  const btn = form.querySelector<HTMLButtonElement>("[data-submit]")!;
  const value = (name = "amount") => toUnits((form.querySelector(`[name=${name}]`) as HTMLInputElement).value);
  switch (form.id) {
    case "p-open":
      return send(c.vault, "open_trove", { owner: me, coll: value("coll"), amount: value() }, "Open trove", btn);
    case "f-coll":
    case "f-debt": {
      const fn = mode(form);
      return send(c.vault, fn, { owner: me, amount: value() }, btn.textContent ?? fn, btn);
    }
    case "p-pool": {
      const dep = mode(form) === "sp_deposit";
      return send(c.pool, dep ? "deposit" : "withdraw", { owner: me, amount: value() }, dep ? "Deposit" : "Withdraw", btn);
    }
    case "p-redeem":
      return send(c.vault, "redeem", { redeemer: me, amount: value() }, "Redeem", btn);
  }
}

/** Fills a field with the largest amount that makes sense. */
function fillMax(kind: string, input: HTMLInputElement) {
  const t = st.trove;
  const v: Record<string, number | undefined> = {
    tbill: st.wallet.tbill,
    coll: mode($("f-coll")) === "add_coll" ? st.wallet.tbill : undefined,
    debt: t && mode($("f-debt")) === "repay" ? Math.min(st.wallet.rusd, t.debt - RESERVE - MIN_NET_DEBT) : undefined,
    pool: mode($("p-pool")) === "sp_deposit" ? st.wallet.rusd : st.dep,
    redeem: st.wallet.rusd,
  };
  const n = v[kind];
  if (n !== undefined && n > 0) input.value = (Math.floor(n * 1e7) / 1e7).toString();
  previewAll();
}

const SEG_LABELS: Record<string, string> = {
  add_coll: "Add", withdraw_coll: "Withdraw", borrow: "Borrow", repay: "Repay", sp_deposit: "Deposit", sp_withdraw: "Withdraw",
};

function wire() {
  $("connect").onclick = () => connect().catch((e) => toast("bad", "Wallet", explain(e)));
  document.querySelector<HTMLElement>("[data-connect]")!.onclick = () => $("connect").click();
  $("trust").onclick = () => void addTrustline();
  $("claim-surplus").onclick = (e) => me && void send(c.vault, "claim_surplus", { owner: me }, "Claim surplus", e.currentTarget as HTMLButtonElement);
  $("sp-claim").onclick = (e) => me && void send(c.pool, "claim_gains", { owner: me }, "Claim TBILL gains", e.currentTarget as HTMLButtonElement);
  $("close").onclick = (e) => me && void send(c.vault, "close_trove", { owner: me }, "Close trove", e.currentTarget as HTMLButtonElement);

  document.querySelectorAll<HTMLButtonElement>(".tabs button").forEach((b) => {
    b.onclick = () => {
      document.querySelectorAll(".tabs button").forEach((x) => x.classList.toggle("active", x === b));
      render();
    };
  });
  document.querySelectorAll<HTMLElement>("[data-seg]").forEach((seg) => {
    const form = seg.closest("form")!;
    seg.querySelectorAll<HTMLButtonElement>("button").forEach((b) => {
      b.onclick = () => {
        seg.querySelectorAll("button").forEach((x) => x.classList.toggle("active", x === b));
        const label = SEG_LABELS[b.dataset.mode!];
        form.querySelector("[data-label]")!.textContent = label;
        form.querySelector("[data-submit]")!.textContent = label;
        const max = form.querySelector<HTMLElement>(".max");
        if (max) max.hidden = ["withdraw_coll", "borrow"].includes(b.dataset.mode!);
        form.querySelector("input")!.value = "";
        previewAll();
      };
    });
  });
  $("f-debt").querySelector<HTMLElement>(".max")!.hidden = true; // Borrow is selected first
  document.querySelectorAll<HTMLFormElement>("form.panel, form.sub-form").forEach((form) => {
    form.addEventListener("input", previewAll);
    form.onsubmit = (e) => {
      e.preventDefault();
      void submit(form);
    };
  });
  document.querySelectorAll<HTMLButtonElement>("[data-max]").forEach((b) => {
    b.onclick = () => fillMax(b.dataset.max!, b.closest(".field")!.querySelector("input")!);
  });
  $("troves").addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLButtonElement>("[data-liquidate]");
    if (b && me) void send(c.vault, "liquidate", { liquidator: me, owner: b.dataset.liquidate }, "Liquidate", b);
  });
}

async function main() {
  cfg = await (await fetch(`${import.meta.env.BASE_URL}config.json`)).json();
  $<HTMLAnchorElement>("explorer").href = `${EXPLORER}/contract/${cfg.vault}`;
  c = await clients();
  wire();
  // Development only: `?as=G…` shows the page as that account would see it (read-only, nothing can be signed).
  const as = import.meta.env.DEV ? new URLSearchParams(location.search).get("as") : null;
  if (as) {
    me = as;
    $("connect").hidden = true;
    $("wallet").hidden = false;
    $("wallet-addr").textContent = short(me);
  }
  await refresh();
  setInterval(() => !busy && refresh().catch(() => {}), 15_000);
}

main().catch((e) => toast("bad", "Could not load the page", explain(e)));
