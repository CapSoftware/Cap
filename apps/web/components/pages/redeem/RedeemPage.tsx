"use client";

import { classNames } from "@cap/utils/helpers";
import { Check, Copy, Download, FileDown } from "lucide-react";
import Link from "next/link";
import {
	type FormEvent,
	useCallback,
	useEffect,
	useId,
	useRef,
	useState,
} from "react";
import { trackEvent } from "@/app/utils/analytics";
import {
	BTN_PRIMARY,
	BTN_SECONDARY,
	MONO,
} from "@/components/pages/HomeTwo/theme";
import {
	claimGift,
	extractLicenseKey,
	giftLink,
	isLicenseKey,
	type LicenseDuration,
	licensesCsv,
	lookupGift,
	lookupPurchase,
	type PurchasedLicense,
	REDEEM_INTENT_STORAGE_KEY,
	type RedeemIntent,
	readRedeemIntent,
	redeemIntentFromLocation,
	retryAfterText,
} from "@/lib/license-redeem";
import { fireConfetti } from "./confetti";
import { CopyButton, GiftShell, NOTE, Panel, useCopied } from "./GiftShell";
import { LicenseCard } from "./LicenseCard";

type View =
	| { kind: "enter"; error?: string }
	| { kind: "opening" }
	| { kind: "claimable"; licenseKey: string; duration: LicenseDuration }
	| {
			kind: "claimed";
			licenseKey: string;
			duration: LicenseDuration;
			email: string;
			emailSent: boolean;
	  }
	| { kind: "redeemed" }
	| { kind: "ordering" }
	| { kind: "order-slow" }
	| {
			kind: "bought";
			duration: LicenseDuration;
			email: string | null;
			licenses: PurchasedLicense[];
	  }
	| {
			kind: "gifted";
			duration: LicenseDuration;
			email: string | null;
			licenses: PurchasedLicense[];
	  };

const PURCHASE_POLL_DELAYS_MS = [0, 1200, 1800, 2500, 3500, 5000, 7000, 9000];

const FIELD =
	"h-[52px] w-full rounded-[12px] border border-[#D3DCE6] bg-white px-4 text-[16px] text-[#111111] outline-none transition-[border-color,box-shadow] duration-200 placeholder:text-[rgba(17,17,17,0.38)] hover:border-[#BCC8D6] focus:border-[#111111] focus:shadow-[0_0_0_3px_rgba(17,17,17,0.08)] disabled:opacity-60";

const refusedMessage = (
	result: { status: "rate_limited"; retryAfter: number } | { status: string },
) =>
	"retryAfter" in result
		? `Too many attempts from this network. Try again in ${retryAfterText(result.retryAfter)}.`
		: "We couldn't reach the license server. Check your connection and try again.";

const storedIntent = () => {
	try {
		return window.sessionStorage.getItem(REDEEM_INTENT_STORAGE_KEY);
	} catch {
		return null;
	}
};

const rememberIntent = (intent: RedeemIntent) => {
	(window as Window & { __capRedeemIntent?: unknown }).__capRedeemIntent =
		intent;
	try {
		window.sessionStorage.setItem(
			REDEEM_INTENT_STORAGE_KEY,
			JSON.stringify(intent),
		);
	} catch {}
};

const stripIntentFromUrl = () => {
	if (!window.location.hash && !window.location.search) return;
	window.history.replaceState(
		window.history.state,
		"",
		window.location.pathname,
	);
};

const forgetIntent = () => {
	delete (window as Window & { __capRedeemIntent?: unknown }).__capRedeemIntent;
	try {
		window.sessionStorage.removeItem(REDEEM_INTENT_STORAGE_KEY);
	} catch {}
};

const ACTIVATE_STEPS = [
	"Download Cap and open it.",
	"Go to Settings, then Plan & license.",
	"Paste your key and choose Activate License.",
];

const ActivateSteps = () => (
	<div className="mt-6 border-t border-[#E1E7EE] pt-6">
		<p className="text-[14px] font-medium text-[#111111]">
			Turn it on in the app
		</p>
		<ol className="mt-4 space-y-3">
			{ACTIVATE_STEPS.map((step, index) => (
				<li key={step} className="flex items-start gap-3">
					<span className="mt-px grid size-5 shrink-0 place-items-center rounded-full bg-[#E2F6EC] text-[12px] font-medium leading-none text-[#3F9974]">
						{index + 1}
					</span>
					<span className="text-[14.5px] leading-snug text-[rgba(17,17,17,0.72)]">
						{step}
					</span>
				</li>
			))}
		</ol>
		<Link
			href="/download"
			className={classNames(BTN_PRIMARY, "mt-6 w-full gap-2")}
		>
			<Download className="relative size-4" strokeWidth={2} />
			<span className="relative">Download Cap</span>
		</Link>
	</div>
);

const KeyRow = ({
	label,
	licenseKey,
	copied,
	onCopy,
}: {
	label?: string;
	licenseKey: string;
	copied: boolean;
	onCopy: () => void;
}) => (
	<div className="flex items-center justify-between gap-3 rounded-[12px] bg-[#F4F7FA] py-3 pl-4 pr-2.5">
		<span className="min-w-0">
			{label ? (
				<span className="mb-1 block text-[12.5px] leading-none text-[rgba(17,17,17,0.5)]">
					{label}
				</span>
			) : null}
			<span
				className={classNames(
					MONO,
					"block select-all break-all text-[13px] leading-[1.35] text-[#111111]",
				)}
			>
				{licenseKey}
			</span>
		</span>
		<CopyButton label="Copy key" active={copied} onClick={onCopy} />
	</div>
);

const downloadCsv = (order: {
	gift: boolean;
	duration: LicenseDuration;
	licenses: PurchasedLicense[];
}) => {
	const csv = licensesCsv({ origin: window.location.origin, ...order });
	const url = URL.createObjectURL(new Blob([csv], { type: "text/csv" }));
	const link = document.createElement("a");
	link.href = url;
	link.download = order.gift ? "cap-gift-links.csv" : "cap-license-keys.csv";
	document.body.append(link);
	link.click();
	link.remove();
	setTimeout(() => URL.revokeObjectURL(url), 0);
	trackEvent("license_csv_downloaded", {
		gift: order.gift,
		quantity: order.licenses.length,
	});
};

const RowCopyButton = ({
	label,
	active,
	onClick,
}: {
	label: string;
	active: boolean;
	onClick: () => void;
}) => (
	<button
		type="button"
		onClick={onClick}
		aria-label={active ? "Copied" : label}
		className="inline-flex size-7 shrink-0 items-center justify-center gap-1.5 rounded-[8px] text-[13px] font-medium text-[rgba(17,17,17,0.72)] transition-colors duration-200 hover:bg-[#E9EEF4] hover:text-[#111111] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111] sm:h-8 sm:w-auto sm:px-2.5"
	>
		{active ? (
			<Check className="size-3.5 text-[#3F9974]" strokeWidth={2.5} />
		) : (
			<Copy className="size-3.5" strokeWidth={2} />
		)}
		<span aria-hidden="true" className="hidden sm:inline">
			{active ? "Copied" : label}
		</span>
	</button>
);

const BulkLicenses = ({
	gift,
	duration,
	licenses,
	copied,
	copy,
}: {
	gift: boolean;
	duration: LicenseDuration;
	licenses: PurchasedLicense[];
	copied: string | null;
	copy: (id: string, text: string) => Promise<void>;
}) => {
	const origin = window.location.origin;
	const open = licenses.filter(
		(license): license is PurchasedLicense & { licenseKey: string } =>
			license.licenseKey !== null,
	);
	const copyAll = () => {
		void copy(
			"all",
			open
				.map((license) =>
					gift ? giftLink(origin, license.licenseKey) : license.licenseKey,
				)
				.join("\n"),
		);
		trackEvent("license_copy_all", { gift, quantity: open.length });
	};

	return (
		<>
			<div
				className={classNames(
					"grid gap-2.5",
					open.length > 0 && "sm:grid-cols-2",
				)}
			>
				<button
					type="button"
					onClick={() => downloadCsv({ gift, duration, licenses })}
					className={classNames(BTN_PRIMARY, "w-full cursor-pointer gap-2")}
				>
					<FileDown className="relative size-4" strokeWidth={2} />
					<span className="relative">Download CSV</span>
				</button>
				{open.length > 0 ? (
					<button
						type="button"
						onClick={copyAll}
						className={classNames(BTN_SECONDARY, "w-full cursor-pointer gap-2")}
					>
						{copied === "all" ? (
							<Check className="size-4 text-[#3F9974]" strokeWidth={2.5} />
						) : (
							<Copy className="size-4" strokeWidth={2} />
						)}
						<span aria-live="polite">
							{copied === "all"
								? "Copied"
								: gift
									? "Copy all links"
									: "Copy all keys"}
						</span>
					</button>
				) : null}
			</div>

			<div className="mt-7 flex items-baseline justify-between gap-3">
				<span className="text-[14px] font-medium text-[#111111]">
					{gift ? "Gift links" : "License keys"}
				</span>
				<span className="text-[13px] tabular-nums text-[rgba(17,17,17,0.55)]">
					{gift && open.length === 0
						? "All claimed"
						: gift && open.length < licenses.length
							? `${open.length} of ${licenses.length} not claimed yet`
							: `${licenses.length} ${gift ? "links" : "keys"}`}
				</span>
			</div>
			<ul className="mt-3 max-h-[min(460px,60vh)] divide-y divide-[#E6ECF2] overflow-y-auto rounded-[14px] border border-[#E1E7EE] bg-[#FAFBFD]">
				{licenses.map((license) => (
					<li
						key={license.position}
						className="flex h-12 items-center gap-1.5 pl-1.5 pr-1 sm:gap-3 sm:pl-3 sm:pr-1.5"
					>
						<span className="hidden w-6 shrink-0 min-[380px]:block sm:w-7 text-right text-[12.5px] tabular-nums text-[rgba(17,17,17,0.42)]">
							{license.position}
						</span>
						{license.licenseKey ? (
							<>
								<span
									className={classNames(
										MONO,
										"min-w-0 flex-1 select-all truncate whitespace-nowrap text-[11.5px] text-[#111111] min-[420px]:text-[12.5px] sm:text-[13.5px]",
									)}
								>
									{license.licenseKey}
								</span>
								<RowCopyButton
									label={gift ? "Copy link" : "Copy"}
									active={copied === `row-${license.position}`}
									onClick={() => {
										const key = license.licenseKey ?? "";
										void copy(
											`row-${license.position}`,
											gift ? giftLink(origin, key) : key,
										);
										if (gift) trackEvent("license_gift_link_copied");
									}}
								/>
							</>
						) : (
							<span className="inline-flex flex-1 items-center gap-1.5 text-[13.5px] text-[#3F9974]">
								<Check className="size-3.5" strokeWidth={2.5} />
								Claimed
							</span>
						)}
					</li>
				))}
			</ul>
		</>
	);
};

export const RedeemPage = ({ licenseApiUrl }: { licenseApiUrl: string }) => {
	const [view, setView] = useState<View>({ kind: "enter" });
	const [order, setOrder] = useState<{
		sessionId: string;
		attempt: number;
	} | null>(null);
	const [keyInput, setKeyInput] = useState("");
	const [email, setEmail] = useState("");
	const [busy, setBusy] = useState(false);
	const [formError, setFormError] = useState<string | null>(null);
	const cardRef = useRef<HTMLDivElement | null>(null);
	const emailRef = useRef<HTMLInputElement | null>(null);
	const lookupRun = useRef(0);
	const keyId = useId();
	const emailId = useId();
	const errorId = useId();
	const { copied, copy } = useCopied();

	const openGift = useCallback(
		async (licenseKey: string, source: "link" | "form") => {
			lookupRun.current += 1;
			const run = lookupRun.current;
			const result = await lookupGift(licenseApiUrl, licenseKey);
			trackEvent("license_gift_lookup", { source, result: result.status });
			if (run !== lookupRun.current) return;
			if (result.status === "claimable") {
				setView({
					kind: "claimable",
					licenseKey,
					duration: result.duration,
				});
				return;
			}
			if (result.status === "redeemed") {
				setView({ kind: "redeemed" });
				return;
			}
			if (result.status === "not_found") forgetIntent();
			setView({
				kind: "enter",
				error:
					result.status === "not_found"
						? "That key doesn't match a gift. Check it and try again."
						: refusedMessage(result),
			});
		},
		[licenseApiUrl],
	);

	const begin = useCallback(
		(intent: RedeemIntent) => {
			setEmail("");
			setFormError(null);
			setBusy(false);
			if ("session" in intent) {
				lookupRun.current += 1;
				setView({ kind: "ordering" });
				setOrder((current) => ({
					sessionId: intent.session,
					attempt: (current?.attempt ?? 0) + 1,
				}));
				return;
			}
			setOrder(null);
			setKeyInput(intent.key);
			setView({ kind: "opening" });
			void openGift(intent.key, "link");
		},
		[openGift],
	);

	useEffect(() => {
		const intent = readRedeemIntent({
			handedOver: (window as Window & { __capRedeemIntent?: unknown })
				.__capRedeemIntent,
			stored: storedIntent(),
			location: window.location,
		});
		if (intent) {
			stripIntentFromUrl();
			begin(intent);
		}
		document.body.classList.remove("rd-pending");

		// Pasting another gift link while already on this page changes only the
		// fragment, so nothing reloads and the inline script never sees it.
		// Analytics reads the URL 50 ms after a change, and by then the key has
		// been stripped here.
		const takeFromUrl = () => {
			const arrived = redeemIntentFromLocation(window.location);
			if (!arrived) return;
			stripIntentFromUrl();
			rememberIntent(arrived);
			begin(arrived);
		};
		window.addEventListener("popstate", takeFromUrl);
		window.addEventListener("hashchange", takeFromUrl);
		return () => {
			window.removeEventListener("popstate", takeFromUrl);
			window.removeEventListener("hashchange", takeFromUrl);
		};
	}, [begin]);

	// Stripe redirects here the moment payment succeeds, usually a second or
	// two before its webhook has created the license, so the order is polled.
	useEffect(() => {
		if (!order) return;
		const { sessionId } = order;
		const controller = new AbortController();
		let timer: ReturnType<typeof setTimeout> | undefined;

		const attempt = async (index: number) => {
			const result = await lookupPurchase(
				licenseApiUrl,
				sessionId,
				controller.signal,
			);
			if (controller.signal.aborted) return;
			if (result.status === "ready") {
				trackEvent("license_purchase_ready", {
					gift: result.gift,
					quantity: result.licenses.length,
					duration: result.duration,
				});
				setView({
					kind: result.gift ? "gifted" : "bought",
					duration: result.duration,
					email: result.email,
					licenses: result.licenses,
				});
				return;
			}
			const next = PURCHASE_POLL_DELAYS_MS[index + 1];
			if (next === undefined || result.status === "rate_limited") {
				setView({ kind: "order-slow" });
				return;
			}
			timer = setTimeout(() => void attempt(index + 1), next);
		};

		setView({ kind: "ordering" });
		void attempt(0);
		return () => {
			controller.abort();
			if (timer) clearTimeout(timer);
		};
	}, [order, licenseApiUrl]);

	useEffect(() => {
		if (view.kind === "claimable") emailRef.current?.focus();
	}, [view.kind]);

	const submitKey = async (event: FormEvent) => {
		event.preventDefault();
		const licenseKey = extractLicenseKey(keyInput);
		if (!isLicenseKey(licenseKey)) {
			setView({
				kind: "enter",
				error: "A license key is 30 letters and numbers. Paste the whole key.",
			});
			return;
		}
		setBusy(true);
		await openGift(licenseKey, "form");
		setBusy(false);
	};

	const submitClaim = async (event: FormEvent) => {
		event.preventDefault();
		if (view.kind !== "claimable") return;
		const address = email.trim();
		if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(address)) {
			setFormError("Enter the email address the license should belong to.");
			return;
		}
		setBusy(true);
		setFormError(null);
		// Another gift or order opened while this claim was in flight owns the
		// page now, so this response must not replace it or clear its intent.
		const run = lookupRun.current;
		const result = await claimGift(licenseApiUrl, view.licenseKey, address);
		trackEvent("license_gift_claim", { result: result.status });
		if (run !== lookupRun.current) return;
		setBusy(false);
		if (result.status === "claimed") {
			forgetIntent();
			setView({
				kind: "claimed",
				licenseKey: view.licenseKey,
				duration: result.duration,
				email: address.toLowerCase(),
				emailSent: result.emailSent,
			});
			void fireConfetti(cardRef.current);
			return;
		}
		if (result.status === "redeemed") {
			setView({ kind: "redeemed" });
			return;
		}
		setFormError(
			result.status === "not_found"
				? "This gift is no longer available."
				: refusedMessage(result),
		);
	};

	const startOver = () => {
		setKeyInput("");
		setEmail("");
		setFormError(null);
		forgetIntent();
		setView({ kind: "enter" });
	};

	const count =
		view.kind === "bought" || view.kind === "gifted" ? view.licenses.length : 1;
	const firstKey =
		view.kind === "bought" && count === 1
			? (view.licenses[0]?.licenseKey ?? null)
			: null;
	const card = {
		count,
		wrapped:
			view.kind === "enter" ||
			view.kind === "opening" ||
			view.kind === "ordering" ||
			view.kind === "order-slow" ||
			view.kind === "gifted",
		licenseKey: view.kind === "claimed" ? view.licenseKey : firstKey,
		owner:
			view.kind === "claimed"
				? view.email
				: view.kind === "bought"
					? view.email
					: view.kind === "redeemed"
						? "Someone else"
						: null,
		duration:
			view.kind === "claimable" ||
			view.kind === "claimed" ||
			view.kind === "bought" ||
			view.kind === "gifted"
				? view.duration
				: null,
	};

	const heading = (() => {
		switch (view.kind) {
			case "enter":
				return {
					title: "Redeem your Cap license",
					body: "Got a gift link or a license key? Enter it here and Cap is yours.",
				};
			case "opening":
				return { title: "Opening your gift", body: "One moment." };
			case "claimable":
				return {
					title: "Someone gave you Cap",
					body:
						view.duration === "lifetime"
							? "A Desktop License for the Cap desktop app, yours for life. Tell us where to send it."
							: "A Desktop License for the Cap desktop app. Tell us where to send it.",
				};
			case "claimed":
				return {
					title: "It's yours",
					body: view.emailSent
						? `Your license is registered to ${view.email}, and the key is on its way to that inbox.`
						: `Your license is registered to ${view.email}. Keep the key below somewhere safe.`,
				};
			case "redeemed":
				return {
					title: "This gift has been claimed",
					body: "A gift link works once. If you claimed it, your key is in your inbox, sent by Cap Licenses.",
				};
			case "ordering":
				return {
					title: "Finishing your order",
					body: "This takes a few seconds.",
				};
			case "order-slow":
				return {
					title: "Almost there",
					body: "Your order is taking longer than usual to appear here. Your license key is also sent by email.",
				};
			case "bought":
				if (view.licenses.length > 1) {
					return {
						title: `Your ${view.licenses.length} licenses are ready`,
						body: view.email
							? `Download them all as a CSV. We also sent every key to ${view.email}.`
							: "Download them all as a CSV before you leave this page.",
					};
				}
				return {
					title: "Your license is ready",
					body: view.email
						? `We also sent the key to ${view.email}.`
						: "Keep this page open until you have saved your key.",
				};
			case "gifted":
				if (view.licenses.every((license) => license.redeemed)) {
					return view.licenses.length === 1
						? {
								title: "Your gift has been claimed",
								body: "The person you sent it to now owns the license.",
							}
						: {
								title: "Your gifts have been claimed",
								body: "Every link from this order has been used.",
							};
				}
				if (view.licenses.length > 1) {
					return {
						title: `${view.licenses.length} gifts, ready to send`,
						body: "Each link is one Cap license. Download them all as a CSV and send one link per person.",
					};
				}
				return {
					title: "Your gift is ready to send",
					body: "Share the link below. Whoever opens it enters their email and the license is theirs.",
				};
		}
	})();

	const panel = (() => {
		switch (view.kind) {
			case "enter":
			case "opening":
				return (
					<Panel>
						<form onSubmit={submitKey} noValidate>
							<label
								htmlFor={keyId}
								className="block text-[14px] font-medium text-[#111111]"
							>
								License key
							</label>
							<input
								id={keyId}
								type="text"
								inputMode="text"
								autoComplete="off"
								autoCapitalize="none"
								autoCorrect="off"
								spellCheck={false}
								value={keyInput}
								onChange={(event) => {
									setKeyInput(event.target.value);
									if (view.kind === "enter" && view.error) {
										setView({ kind: "enter" });
									}
								}}
								placeholder="Paste your key or gift link"
								disabled={busy || view.kind === "opening"}
								aria-invalid={view.kind === "enter" && Boolean(view.error)}
								aria-describedby={
									view.kind === "enter" && view.error ? errorId : undefined
								}
								className={classNames(FIELD, MONO, "mt-2.5 text-[15px]")}
							/>
							{view.kind === "enter" && view.error ? (
								<p
									id={errorId}
									role="alert"
									className="mt-2.5 text-[13.5px] leading-[1.45] text-[#B4321F]"
								>
									{view.error}
								</p>
							) : null}
							<button
								type="submit"
								disabled={busy || view.kind === "opening"}
								className={classNames(
									BTN_PRIMARY,
									"mt-5 w-full cursor-pointer disabled:cursor-not-allowed disabled:opacity-60",
								)}
							>
								<span className="relative">
									{busy || view.kind === "opening" ? "Checking..." : "Continue"}
								</span>
							</button>
						</form>
						<p className={classNames(NOTE, "mt-5")}>
							Bought Cap for yourself? There is nothing to redeem. Paste your
							key into the app under Settings, then Plan &amp; license.
						</p>
					</Panel>
				);
			case "claimable":
				return (
					<Panel>
						<form onSubmit={submitClaim} noValidate>
							<label
								htmlFor={emailId}
								className="block text-[14px] font-medium text-[#111111]"
							>
								Your email
							</label>
							<input
								ref={emailRef}
								id={emailId}
								type="email"
								inputMode="email"
								autoComplete="email"
								value={email}
								onChange={(event) => {
									setEmail(event.target.value);
									setFormError(null);
								}}
								placeholder="you@example.com"
								disabled={busy}
								aria-invalid={Boolean(formError)}
								aria-describedby={formError ? errorId : undefined}
								className={classNames(FIELD, "mt-2.5")}
							/>
							{formError ? (
								<p
									id={errorId}
									role="alert"
									className="mt-2.5 text-[13.5px] leading-[1.45] text-[#B4321F]"
								>
									{formError}
								</p>
							) : null}
							<button
								type="submit"
								disabled={busy}
								className={classNames(
									BTN_PRIMARY,
									"mt-5 w-full cursor-pointer disabled:cursor-not-allowed disabled:opacity-60",
								)}
							>
								<span className="relative">
									{busy ? "Claiming..." : "Claim license"}
								</span>
							</button>
						</form>
						<p className={classNames(NOTE, "mt-5")}>
							The license is registered to this address and the key is emailed
							there. You will use it if you ever move Cap to another device.
						</p>
					</Panel>
				);
			case "claimed":
				return (
					<Panel>
						<KeyRow
							licenseKey={view.licenseKey}
							copied={copied === "key-0"}
							onCopy={() => void copy("key-0", view.licenseKey)}
						/>
						<ActivateSteps />
					</Panel>
				);
			case "redeemed":
				return (
					<Panel>
						<p className="text-[14.5px] leading-[1.55] text-[rgba(17,17,17,0.72)]">
							Not you? Ask the person who sent the link. They can see which of
							their gifts have been claimed.
						</p>
						<button
							type="button"
							onClick={startOver}
							className={classNames(
								BTN_SECONDARY,
								"mt-5 w-full cursor-pointer",
							)}
						>
							Enter a different key
						</button>
					</Panel>
				);
			case "ordering":
				return (
					<output className={classNames(NOTE, "block text-center")}>
						Preparing your license...
					</output>
				);
			case "order-slow":
				return (
					<Panel>
						<button
							type="button"
							onClick={() =>
								setOrder(
									(current) =>
										current && { ...current, attempt: current.attempt + 1 },
								)
							}
							className={classNames(BTN_PRIMARY, "w-full cursor-pointer")}
						>
							<span className="relative">Check again</span>
						</button>
					</Panel>
				);
			case "bought":
				if (view.licenses.length > 1) {
					return (
						<Panel className="p-4">
							<BulkLicenses
								gift={false}
								duration={view.duration}
								licenses={view.licenses}
								copied={copied}
								copy={copy}
							/>
							<ActivateSteps />
						</Panel>
					);
				}
				return (
					<Panel>
						<div className="space-y-2.5">
							{view.licenses.map((license, index) =>
								license.licenseKey ? (
									<KeyRow
										key={license.licenseKey}
										label={
											view.licenses.length > 1
												? `License ${index + 1}`
												: undefined
										}
										licenseKey={license.licenseKey}
										copied={copied === `key-${index}`}
										onCopy={() =>
											void copy(`key-${index}`, license.licenseKey ?? "")
										}
									/>
								) : null,
							)}
						</div>
						<ActivateSteps />
					</Panel>
				);
			case "gifted":
				if (view.licenses.length > 1) {
					return (
						<Panel className="p-4">
							<BulkLicenses
								gift
								duration={view.duration}
								licenses={view.licenses}
								copied={copied}
								copy={copy}
							/>
							{view.licenses.some((license) => !license.redeemed) ? (
								<p className={classNames(NOTE, "mt-5")}>
									{view.email
										? `We also emailed every link to ${view.email}. `
										: ""}
									Each link works once, and anyone who has it can claim it, so
									send each one only to the person it is for.
								</p>
							) : null}
						</Panel>
					);
				}
				return (
					<Panel>
						<ul className="space-y-2.5">
							{view.licenses.map((license, index) => {
								const link = license.redeemed
									? null
									: giftLink(window.location.origin, license.licenseKey);
								return (
									<li
										key={license.position}
										className="flex items-center justify-between gap-3 rounded-[12px] bg-[#F4F7FA] py-2.5 pl-4 pr-2.5"
									>
										<span className="min-w-0">
											<span
												className={classNames(
													"block leading-none",
													link
														? "mb-1.5 text-[12.5px] text-[rgba(17,17,17,0.5)]"
														: "py-2 text-[14.5px] text-[rgba(17,17,17,0.72)]",
												)}
											>
												{view.licenses.length > 1
													? `Gift ${index + 1}`
													: "Gift link"}
											</span>
											{link ? (
												<span
													className={classNames(
														MONO,
														"block truncate text-[13.5px] leading-[1.35] text-[#111111]",
													)}
												>
													{link.replace(/^https?:\/\//, "")}
												</span>
											) : null}
										</span>
										{link ? (
											<CopyButton
												label="Copy link"
												active={copied === `gift-${index}`}
												onClick={() => {
													void copy(`gift-${index}`, link);
													trackEvent("license_gift_link_copied");
												}}
											/>
										) : (
											<span className="mr-1.5 inline-flex shrink-0 items-center gap-1.5 text-[13.5px] font-medium text-[#3F9974]">
												<Check className="size-3.5" strokeWidth={2.5} />
												Claimed
											</span>
										)}
									</li>
								);
							})}
						</ul>
						{view.licenses.some((license) => !license.redeemed) ? (
							<p className={classNames(NOTE, "mt-5")}>
								{view.email
									? `We also emailed ${view.licenses.length === 1 ? "this link" : "these links"} to ${view.email}. `
									: ""}
								A link works once, and anyone who has it can claim it, so send
								it only to the person it is for.
							</p>
						) : null}
					</Panel>
				);
		}
	})();

	return (
		<GiftShell
			title={heading.title}
			body={heading.body}
			wide={count > 1}
			card={
				<div ref={cardRef}>
					<LicenseCard {...card} />
				</div>
			}
		>
			{panel}
		</GiftShell>
	);
};
