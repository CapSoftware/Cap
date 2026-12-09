"use client";

import {
	Button,
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Input,
	SelectContent,
	SelectItem,
	SelectRoot,
	SelectTrigger,
	SelectValue,
} from "@cap/ui";
import { useMutation } from "@tanstack/react-query";
import clsx from "clsx";
import { Check, Copy, KeyRound, Trash2 } from "lucide-react";
import { useRouter } from "next/navigation";
import { useId, useState } from "react";
import { toast } from "sonner";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { Tooltip } from "@/components/Tooltip";
import { ApiKeyDisplay } from "../../../_components/ApiKeyDisplay";
import {
	SettingsCard,
	SettingsRow,
	SettingsSection,
	StatusChip,
} from "../../organization/_components/settings-ui";
import {
	type CliApiKeySummary,
	createCliApiKey,
	revokeCliApiKey,
} from "../server";

const profileOptions = [
	{
		value: "creator",
		label: "Creator",
		description: "Caps, uploads, library, analytics and notifications",
	},
	{
		value: "admin",
		label: "Admin",
		description: "Creator, plus organizations, billing and integrations",
	},
	{
		value: "full",
		label: "Full",
		description: "Admin, plus developer apps and credentials",
	},
];

const expiryOptions = [
	{ value: "30", label: "30 days" },
	{ value: "90", label: "90 days" },
	{ value: "365", label: "1 year" },
];

// Locale-pinned so the server-rendered HTML matches what every browser hydrates.
const formatDate = (iso: string) =>
	new Date(iso).toLocaleDateString("en-US", {
		year: "numeric",
		month: "short",
		day: "numeric",
	});

export const CliApiKeys = ({
	initialKeys,
	loadFailed = false,
}: {
	initialKeys: CliApiKeySummary[];
	loadFailed?: boolean;
}) => {
	const router = useRouter();
	const [keys, setKeys] = useState(initialKeys);
	const [createOpen, setCreateOpen] = useState(false);
	const [name, setName] = useState("");
	const [profile, setProfile] = useState("creator");
	const [expiresInDays, setExpiresInDays] = useState("90");
	const [mintedToken, setMintedToken] = useState<string | null>(null);
	const [revokeTarget, setRevokeTarget] = useState<CliApiKeySummary | null>(
		null,
	);
	const [tokenCopied, setTokenCopied] = useState(false);
	const nameId = useId();
	const profileId = useId();
	const expiryId = useId();

	const setCreateDialogOpen = (open: boolean) => {
		setCreateOpen(open);
		if (!open) {
			setName("");
			setProfile("creator");
			setExpiresInDays("90");
		}
	};

	const copyToken = async () => {
		if (!mintedToken) return;
		try {
			await navigator.clipboard.writeText(mintedToken);
			setTokenCopied(true);
			toast.success("Key copied");
			setTimeout(() => setTokenCopied(false), 1500);
		} catch {
			toast.error("Couldn't copy the key. Select it and copy it instead.");
		}
	};

	const createMutation = useMutation({
		mutationFn: () =>
			createCliApiKey({
				name,
				profile,
				expiresInDays: Number(expiresInDays),
			}),
		onSuccess: ({ token, key }) => {
			setKeys((current) => [key, ...current]);
			setCreateDialogOpen(false);
			setTokenCopied(false);
			setMintedToken(token);
			router.refresh();
		},
		onError: (error) => {
			toast.error(
				error instanceof Error ? error.message : "Failed to create API key",
			);
		},
	});

	const revokeMutation = useMutation({
		mutationFn: (keyId: string) => revokeCliApiKey(keyId),
		onSuccess: (_, keyId) => {
			setKeys((current) => current.filter((key) => key.id !== keyId));
			setRevokeTarget(null);
			toast.success("API key revoked");
			router.refresh();
		},
		onError: () => {
			toast.error("Failed to revoke API key");
		},
	});

	return (
		<SettingsSection title="Cap CLI access">
			<SettingsCard>
				<SettingsRow
					title="API keys"
					description={
						<>
							API keys authenticate the Cap CLI in environments without a
							browser, such as CI runners and remote sandboxes. Keys created by{" "}
							<code className="px-1 py-0.5 text-caption rounded bg-app-sunken">
								cap auth login
							</code>{" "}
							also appear here.
						</>
					}
					control={
						<Button
							type="button"
							variant="secondary"
							icon={<KeyRound aria-hidden className="size-3.5" />}
							onClick={() => setCreateOpen(true)}
						>
							Create API key
						</Button>
					}
				/>
				{loadFailed && (
					<div className="px-4 py-3.5 sm:px-5">
						<div
							role="alert"
							className="px-3 py-2.5 rounded-lg border text-ui border-app-danger-line bg-app-danger-soft text-app-danger-text"
						>
							Your API keys could not be loaded. Refresh the page to try again.
							Existing keys are still active and can be revoked once the list
							loads.
						</div>
					</div>
				)}
				{keys.map((key) => {
					const expired = new Date(key.expiresAt).getTime() <= Date.now();
					const scopeCount = key.scopes.length;
					return (
						<div
							className="flex gap-3 justify-between items-center px-4 py-3 sm:px-5"
							key={key.id}
						>
							<div className="flex gap-3 items-center min-w-0">
								<div className="flex justify-center items-center rounded-lg size-8 shrink-0 bg-app-sunken">
									<KeyRound aria-hidden className="size-3.5 text-fg-2" />
								</div>
								<div className="min-w-0">
									<div className="flex gap-2 items-center min-w-0">
										<p
											className={
												expired
													? "font-medium truncate text-body text-fg-2"
													: "font-medium truncate text-body text-fg-1"
											}
										>
											{key.name}
										</p>
										{expired && <StatusChip tone="danger">Expired</StatusChip>}
									</div>
									<p className="tabular-nums text-caption text-fg-2">
										{scopeCount} {scopeCount === 1 ? "scope" : "scopes"} ·
										created {formatDate(key.createdAt)} ·{" "}
										{key.lastUsedAt
											? `last used ${formatDate(key.lastUsedAt)}`
											: "never used"}
										{expired ? null : ` · expires ${formatDate(key.expiresAt)}`}
									</p>
								</div>
							</div>
							<Tooltip content="Revoke">
								<AppButton
									variant="ghost"
									square
									className="hit text-fg-3 hover:bg-app-danger-soft hover:text-app-danger-text"
									aria-label={`Revoke API key ${key.name}`}
									onClick={() => setRevokeTarget(key)}
								>
									<Icon icon={Trash2} size={14} />
								</AppButton>
							</Tooltip>
						</div>
					);
				})}
			</SettingsCard>

			<Dialog open={createOpen} onOpenChange={setCreateDialogOpen}>
				<DialogContent>
					<DialogHeader>
						<DialogTitle>Create API key</DialogTitle>
					</DialogHeader>
					<form
						onSubmit={(event) => {
							event.preventDefault();
							createMutation.mutate();
						}}
					>
						<div className="p-5 space-y-5">
							<div className="space-y-1.5">
								<label
									className="block font-medium text-ui text-fg-1"
									htmlFor={nameId}
								>
									Name
								</label>
								<Input
									id={nameId}
									maxLength={100}
									onChange={(event) => setName(event.target.value)}
									placeholder="e.g. Build sandbox"
									type="text"
									value={name}
								/>
							</div>
							<fieldset>
								<legend className="mb-1.5 font-medium text-ui text-fg-1">
									Access profile
								</legend>
								<div className="flex flex-col gap-0.5 -mx-2.5">
									{profileOptions.map((option) => (
										<ProfileOption
											key={option.value}
											name={profileId}
											value={option.value}
											label={option.label}
											hint={option.description}
											checked={profile === option.value}
											onSelect={() => setProfile(option.value)}
										/>
									))}
								</div>
							</fieldset>
							<div className="space-y-1.5">
								<label
									className="block font-medium text-ui text-fg-1"
									htmlFor={expiryId}
								>
									Expires after
								</label>
								<SelectRoot
									onValueChange={setExpiresInDays}
									value={expiresInDays}
								>
									<SelectTrigger id={expiryId} className="w-full">
										<SelectValue placeholder="Expiry" />
									</SelectTrigger>
									<SelectContent>
										{expiryOptions.map((option) => (
											<SelectItem key={option.value} value={option.value}>
												{option.label}
											</SelectItem>
										))}
									</SelectContent>
								</SelectRoot>
							</div>
						</div>
						<DialogFooter>
							<AppButton
								type="button"
								variant="secondary"
								className="[@media(pointer:coarse)]:h-10"
								onClick={() => setCreateDialogOpen(false)}
							>
								Cancel
							</AppButton>
							<Button
								type="submit"
								size="sm"
								variant="primary"
								disabled={name.trim().length === 0 || createMutation.isPending}
								spinner={createMutation.isPending}
								spinnerColor="currentColor"
								spinnerBorderColor="rgba(128,128,128,0.25)"
							>
								{createMutation.isPending ? "Creating…" : "Create key"}
							</Button>
						</DialogFooter>
					</form>
				</DialogContent>
			</Dialog>

			<Dialog
				open={mintedToken !== null}
				onOpenChange={(open) => {
					if (!open) setMintedToken(null);
				}}
			>
				{/* The key is shown once, so only the footer can close this. */}
				<DialogContent
					hideCloseButton
					onInteractOutside={(event) => event.preventDefault()}
					onEscapeKeyDown={(event) => event.preventDefault()}
				>
					<DialogHeader description="It won't be shown again.">
						<DialogTitle>Copy your API key</DialogTitle>
					</DialogHeader>
					<div className="p-5 space-y-1.5">
						{mintedToken && (
							<ApiKeyDisplay label="API key" value={mintedToken} />
						)}
						<p className="text-caption text-fg-2">
							Set it as <code>CAP_API_KEY</code> where the Cap CLI runs, then
							check with <code>cap auth status --json</code>.
						</p>
					</div>
					<DialogFooter>
						<AppButton
							type="button"
							variant="secondary"
							className="[@media(pointer:coarse)]:h-10"
							onClick={copyToken}
						>
							<Icon icon={tokenCopied ? Check : Copy} size={14} />
							{tokenCopied ? "Copied" : "Copy key"}
						</AppButton>
						<AppButton
							type="button"
							variant="primary"
							className="[@media(pointer:coarse)]:h-10"
							onClick={() => setMintedToken(null)}
						>
							I've saved it
						</AppButton>
					</DialogFooter>
				</DialogContent>
			</Dialog>

			<Dialog
				open={revokeTarget !== null}
				onOpenChange={(open) => {
					if (!open) setRevokeTarget(null);
				}}
			>
				<DialogContent>
					<DialogHeader>
						<DialogTitle>Revoke this API key?</DialogTitle>
						<DialogDescription className="p-0 text-ui text-fg-2">
							<span className="block font-medium truncate text-fg-1">
								{revokeTarget?.name}
							</span>
							Anything authenticating with this key loses access immediately.
						</DialogDescription>
					</DialogHeader>
					<DialogFooter>
						<AppButton
							type="button"
							variant="secondary"
							className="[@media(pointer:coarse)]:h-10"
							onClick={() => setRevokeTarget(null)}
						>
							Cancel
						</AppButton>
						<Button
							type="button"
							size="sm"
							variant="destructive"
							disabled={revokeMutation.isPending}
							spinner={revokeMutation.isPending}
							spinnerColor="currentColor"
							spinnerBorderColor="rgba(128,128,128,0.25)"
							onClick={() =>
								revokeTarget && revokeMutation.mutate(revokeTarget.id)
							}
						>
							{revokeMutation.isPending ? "Revoking…" : "Revoke key"}
						</Button>
					</DialogFooter>
				</DialogContent>
			</Dialog>
		</SettingsSection>
	);
};

const ProfileOption = ({
	name,
	value,
	label,
	hint,
	checked,
	onSelect,
}: {
	name: string;
	value: string;
	label: string;
	hint: string;
	checked: boolean;
	onSelect: () => void;
}) => (
	<label className="flex gap-3 items-start px-2.5 py-2 w-full rounded-lg transition-colors duration-150 cursor-pointer hover:bg-app-hover has-[:focus-visible]:outline has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-offset-2 has-[:focus-visible]:outline-app-accent">
		<input
			type="radio"
			name={name}
			value={value}
			checked={checked}
			onChange={onSelect}
			className="sr-only"
		/>
		<span
			aria-hidden
			className={clsx(
				"grid place-items-center mt-px rounded-full border transition-colors duration-150 size-4 shrink-0",
				checked
					? "border-app-accent bg-app-accent"
					: "border-app-line-strong bg-app-surface",
			)}
		>
			{checked && <span className="bg-white rounded-full size-1.5" />}
		</span>
		<span className="min-w-0">
			<span className="block font-medium text-ui text-fg-1">{label}</span>
			<span className="block text-caption text-fg-2">{hint}</span>
		</span>
	</label>
);
