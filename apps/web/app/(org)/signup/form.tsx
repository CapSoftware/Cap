"use client";

import { Button, Input, LogoBadge } from "@cap/ui";
import { captureException } from "@sentry/nextjs";
import { AnimatePresence, motion } from "framer-motion";
import { AlertCircle, ArrowLeft, ArrowUpRight, Mail } from "lucide-react";
import Image from "next/image";
import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import { signIn } from "next-auth/react";
import {
	useCallback,
	useEffect,
	useId,
	useRef,
	useState,
	useTransition,
} from "react";
import { toast } from "sonner";
import { getOrganizationSSOData } from "@/actions/organization/get-organization-sso-data";
import { trackEvent } from "@/app/utils/analytics";
import { Icon } from "@/components/app-ui/icon";
import { usePublicEnv } from "@/utils/public-env";
import { getEmailCodeCooldownSeconds, requestEmailCode } from "../auth-email";
import {
	EntryDivider,
	EntryHeading,
	EntryLegal,
	entryBackClass,
	entryCardClass,
	entryFade,
	entryLabelClass,
	entryLinkClass,
	nextQuery,
} from "../entry-ui";
import { signInWithGoogleOneTap, useGoogleOneTap } from "../google-one-tap";
import {
	clearOnboardingNextPath,
	rememberOnboardingNextPath,
} from "../onboarding-next";
import { getSafeNextPath } from "../safe-next";
import { SsoErrorNotice } from "../sso-error-notice";

export function SignupForm() {
	const searchParams = useSearchParams();
	const router = useRouter();
	const next = searchParams?.get("next");
	const [email, setEmail] = useState("");
	const [loading, setLoading] = useState(false);
	const [emailSent, setEmailSent] = useState(false);
	const [oauthError, setOauthError] = useState(false);
	const [showOrgInput, setShowOrgInput] = useState(
		Boolean(
			searchParams?.get("organizationId") ||
				searchParams?.get("connection_id") ||
				searchParams?.get("error") === "SsoMissingProfileAttributes" ||
				searchParams?.get("sso") === "1",
		),
	);
	const [ssoIdentifier, setSsoIdentifier] = useState("");
	const [ssoLoading, startSsoTransition] = useTransition();
	const [organizationName, setOrganizationName] = useState<string | null>(null);
	const [lastEmailSentTime, setLastEmailSentTime] = useState<number | null>(
		null,
	);
	const workosSignInStarted = useRef(false);
	const workosSignInPending = useRef(false);
	const signupFormMounted = useRef(false);
	const getNextPath = useCallback(
		() => (next ? getSafeNextPath(next, window.location.origin) : null),
		[next],
	);
	const publicEnv = usePublicEnv();
	const handleGoogleOneTapCredential = useCallback(
		(credential: string) => {
			void signInWithGoogleOneTap({
				credential,
				nextPath: getNextPath(),
				isSignup: true,
				authSurface: "signup",
			});
		},
		[getNextPath],
	);
	const cancelGoogleOneTap = useGoogleOneTap({
		clientId: publicEnv.googleAuthAvailable
			? publicEnv.googleOneTapClientId
			: null,
		enabled:
			!showOrgInput &&
			!emailSent &&
			!searchParams?.get("error") &&
			!searchParams?.get("mobileProvider") &&
			!searchParams?.get("organizationId") &&
			!searchParams?.get("connection_id") &&
			searchParams?.get("sso") !== "1",
		context: "signup",
		onCredential: handleGoogleOneTapCredential,
	});

	useEffect(() => {
		const nextPath = getNextPath();
		if (nextPath) rememberOnboardingNextPath(nextPath);
		else clearOnboardingNextPath();
	}, [getNextPath]);

	useEffect(() => {
		signupFormMounted.current = true;
		return () => {
			signupFormMounted.current = false;
		};
	}, []);

	useEffect(() => {
		const error = searchParams?.get("error");

		const handleErrors = () => {
			if (error === "OAuthAccountNotLinked") {
				setOauthError(true);
				return;
			} else if (error === "SsoMissingProfileAttributes") {
				setShowOrgInput(true);
				return;
			} else if (error === "SignupBlocked") {
				return;
			} else if (error === "DisposableEmail") {
				return toast.error(
					"Temporary email addresses can't be used with Cap. Please use your work or personal email.",
				);
			} else if (error === "SsoSessionExpired") {
				setShowOrgInput(true);
				return toast.error(
					"Your SSO sign-in session expired. Enter your work email or domain to start again.",
				);
			} else if (error === "SsoSignInFailed") {
				setShowOrgInput(true);
				return toast.error(
					"SSO sign-in could not be completed. Start again with your work email or domain, or contact your organization's administrator.",
				);
			} else if (error === "profile_not_allowed_outside_organization") {
				return toast.error(
					"Your email domain is not authorized for SSO access. Please use your work email or contact your administrator.",
				);
			} else if (error === "signin_consent_denied") {
				return toast.error(
					"SSO sign-in was canceled. Only continue if you recognize your organization's identity provider.",
				);
			} else if (error) {
				return toast.error(
					"Sign-in could not be completed. Please try again, or contact your organization's administrator if you use SSO.",
				);
			}
		};
		handleErrors();
	}, [searchParams]);

	useEffect(() => {
		const pendingPriceId = localStorage.getItem("pendingPriceId");
		const pendingQuantity = localStorage.getItem("pendingQuantity") ?? "1";
		if (emailSent && pendingPriceId) {
			localStorage.removeItem("pendingPriceId");
			localStorage.removeItem("pendingQuantity");

			// Wait a bit to ensure the user is created
			setTimeout(async () => {
				const response = await fetch(`/api/settings/billing/subscribe`, {
					method: "POST",
					headers: {
						"Content-Type": "application/json",
					},
					body: JSON.stringify({
						priceId: pendingPriceId,
						quantity: parseInt(pendingQuantity, 10),
					}),
				});
				const data = await response.json();

				if (data.url) {
					window.location.href = data.url;
				}
			}, 2000);
		}
	}, [emailSent]);

	const handleGoogleSignIn = () => {
		cancelGoogleOneTap();
		const nextPath = getNextPath();
		trackEvent("auth_started", {
			method: "google",
			is_signup: true,
			auth_surface: "signup",
		});
		signIn("google", {
			...(nextPath ? { callbackUrl: nextPath } : {}),
		}).catch((error) => {
			captureException(error, {
				tags: { auth_provider: "google", auth_surface: "signup" },
			});
			toast.error(
				"Could not start sign-in. Check your connection and try again.",
			);
		});
	};

	const handleWorkosSignIn = useCallback(
		(identifier: string, connectionId?: string) => {
			if (workosSignInPending.current) return;
			workosSignInPending.current = true;
			cancelGoogleOneTap();
			setOrganizationName(null);

			startSsoTransition(async () => {
				try {
					const data = await getOrganizationSSOData(
						identifier,
						connectionId,
						getNextPath() ?? "/dashboard",
					);
					if (!signupFormMounted.current) return;
					setOrganizationName(data.name);
					trackEvent("auth_started", {
						method: "workos",
						is_signup: true,
						auth_surface: "signup",
					});
					await signIn(
						"workos",
						{ callbackUrl: getNextPath() ?? "/dashboard" },
						{
							connection: data.connectionId,
						},
					);
				} catch {
					if (!signupFormMounted.current) return;
					setOrganizationName(null);
					setSsoIdentifier(identifier);
					setShowOrgInput(true);
					toast.error(
						"SSO is not available for this organization yet. Check your work email or domain, or contact your administrator.",
					);
				} finally {
					workosSignInPending.current = false;
				}
			});
		},
		[cancelGoogleOneTap, getNextPath],
	);

	useEffect(() => {
		if (searchParams?.get("error")) return;
		const organizationId = searchParams?.get("organizationId");
		const connectionId = searchParams?.get("connection_id");
		if (!organizationId && !connectionId) return;
		if (workosSignInStarted.current) return;
		workosSignInStarted.current = true;
		setShowOrgInput(true);
		setSsoIdentifier(organizationId ?? "");
		handleWorkosSignIn(organizationId ?? "", connectionId ?? undefined);
	}, [handleWorkosSignIn, searchParams]);

	const handleOrganizationLookup = (e: React.FormEvent) => {
		e.preventDefault();
		const identifier = ssoIdentifier.trim();
		if (!identifier) {
			toast.error("Enter your work email or domain.");
			return;
		}
		handleWorkosSignIn(identifier);
	};

	return (
		<div className={entryCardClass}>
			{showOrgInput && (
				<button
					type="button"
					onClick={() => setShowOrgInput(false)}
					disabled={ssoLoading}
					className={`hit ${entryBackClass}`}
				>
					<Icon icon={ArrowLeft} />
					Back
				</button>
			)}
			<Link className="flex mx-auto rounded-lg size-fit focus-ring" href="/">
				<LogoBadge className="size-10" />
			</Link>
			<EntryHeading title="Create your Cap account">
				Beautiful screen recordings, owned by you.
			</EntryHeading>
			<div className="flex flex-col gap-3 mt-7">
				<SsoErrorNotice error={searchParams?.get("error")} />
				<AnimatePresence mode="wait" initial={false}>
					{showOrgInput ? (
						<motion.div
							key="sso"
							initial={{ opacity: 0 }}
							animate={{ opacity: 1 }}
							exit={{ opacity: 0 }}
							transition={entryFade}
						>
							<SignupWithSSO
								handleOrganizationLookup={handleOrganizationLookup}
								identifier={ssoIdentifier}
								setIdentifier={setSsoIdentifier}
								organizationName={organizationName}
								loading={ssoLoading}
							/>
						</motion.div>
					) : (
						<motion.form
							key="email"
							initial={{ opacity: 0 }}
							animate={{ opacity: 1 }}
							exit={{ opacity: 0 }}
							transition={entryFade}
							noValidate
							onSubmit={async (e) => {
								e.preventDefault();
								cancelGoogleOneTap();

								const remainingSeconds =
									getEmailCodeCooldownSeconds(lastEmailSentTime);
								if (remainingSeconds > 0) {
									toast.error(
										`Please wait ${remainingSeconds} seconds before requesting a new code.`,
									);
									return;
								}

								setLoading(true);
								try {
									const nextPath = getNextPath();
									const normalizedEmail = await requestEmailCode({
										email,
										next: nextPath,
										isSignup: true,
										authSurface: "signup",
									});
									if (!normalizedEmail) return;

									const sentAt = Date.now();
									setEmailSent(true);
									setLastEmailSentTime(sentAt);
									const params = new URLSearchParams({
										email: normalizedEmail,
										...(nextPath && { next: nextPath }),
										lastSent: sentAt.toString(),
									});
									router.push(`/verify-otp?${params.toString()}`);
								} catch {
									setEmailSent(false);
									toast.error(
										"Sign up is taking longer than expected. Check your connection or browser extensions, then try again.",
									);
								} finally {
									setLoading(false);
								}
							}}
						>
							<NormalSignup
								setShowOrgInput={(show) => {
									if (show) cancelGoogleOneTap();
									setShowOrgInput(show);
								}}
								email={email}
								emailSent={emailSent}
								setEmail={setEmail}
								loading={loading}
								oauthError={oauthError}
								handleGoogleSignIn={handleGoogleSignIn}
								loginHref={`/login${nextQuery(next)}`}
							/>
						</motion.form>
					)}
				</AnimatePresence>
				<EntryLegal className="mt-4" />
			</div>
		</div>
	);
}

const SignupWithSSO = ({
	handleOrganizationLookup,
	identifier,
	setIdentifier,
	organizationName,
	loading,
}: {
	handleOrganizationLookup: (e: React.FormEvent) => void;
	identifier: string;
	setIdentifier: (identifier: string) => void;
	organizationName: string | null;
	loading: boolean;
}) => {
	const identifierInputId = useId();
	const identifierHintId = useId();

	return (
		<form onSubmit={handleOrganizationLookup} className="flex flex-col gap-3">
			<div>
				<label htmlFor={identifierInputId} className={entryLabelClass}>
					Work email or domain
				</label>
				<Input
					id={identifierInputId}
					name="organization"
					placeholder="you@company.com or company.com"
					autoComplete="username"
					autoCapitalize="none"
					autoCorrect="off"
					required
					value={identifier}
					disabled={loading}
					onChange={(e) => setIdentifier(e.target.value)}
					aria-describedby={identifierHintId}
					className="w-full max-w-full h-10"
				/>
				<p
					id={identifierHintId}
					className="mt-1.5 text-caption text-fg-2"
					aria-live="polite"
				>
					{organizationName
						? `Signing in to ${organizationName}…`
						: "Your organization must have SSO set up before you can continue."}
				</p>
			</div>
			<Button
				type="submit"
				variant="primary"
				size="lg"
				className="w-full max-w-full"
				disabled={loading}
				spinner={loading}
			>
				{loading ? "Connecting to SSO…" : "Continue with SSO"}
			</Button>
		</form>
	);
};

const NormalSignup = ({
	setShowOrgInput,
	email,
	emailSent,
	setEmail,
	loading,
	oauthError,
	handleGoogleSignIn,
	loginHref,
}: {
	setShowOrgInput: (show: boolean) => void;
	email: string;
	emailSent: boolean;
	setEmail: (email: string) => void;
	loading: boolean;
	oauthError: boolean;
	handleGoogleSignIn: () => void;
	loginHref: string;
}) => {
	const publicEnv = usePublicEnv();
	const emailInputId = useId();
	const oauthErrorId = useId();

	return (
		<div>
			<div className="flex flex-col gap-3">
				<div>
					<label htmlFor={emailInputId} className={entryLabelClass}>
						Email
					</label>
					<Input
						id={emailInputId}
						name="email"
						autoFocus
						type="email"
						placeholder={emailSent ? "" : "you@company.com"}
						autoComplete="email"
						required
						value={email}
						disabled={emailSent || loading}
						aria-describedby={oauthError ? oauthErrorId : undefined}
						className="h-10"
						onChange={(e) => {
							setEmail(e.target.value.toLowerCase());
						}}
					/>
					{oauthError && (
						<p
							id={oauthErrorId}
							role="alert"
							className="flex gap-1.5 items-center mt-1.5 text-caption text-app-danger-text"
						>
							<Icon icon={AlertCircle} size={14} className="shrink-0" />
							This email already signs in with a code. Enter it above to
							continue.
						</p>
					)}
				</div>
				<Button
					variant="primary"
					size="lg"
					type="submit"
					className="w-full"
					disabled={loading || emailSent}
					spinner={loading}
					icon={loading ? undefined : <Icon icon={Mail} />}
				>
					{loading ? "Sending code…" : "Continue with email"}
				</Button>
			</div>
			{(publicEnv.googleAuthAvailable || publicEnv.workosAuthAvailable) && (
				<>
					<EntryDivider />
					<div className="flex flex-col gap-2">
						{publicEnv.googleAuthAvailable && !oauthError && (
							<Button
								variant="gray"
								size="lg"
								type="button"
								className="w-full"
								onClick={handleGoogleSignIn}
								disabled={loading}
							>
								<Image
									src="/google.svg"
									alt=""
									aria-hidden
									width={16}
									height={16}
								/>
								Continue with Google
							</Button>
						)}
						{publicEnv.workosAuthAvailable && (
							<Button
								variant="gray"
								size="lg"
								type="button"
								className="w-full"
								onClick={() => setShowOrgInput(true)}
								disabled={loading}
							>
								<Icon icon={ArrowUpRight} />
								Continue with SSO
							</Button>
						)}
					</div>
				</>
			)}
			<p className="mt-5 text-center text-caption text-fg-2">
				Already have an account?{" "}
				<Link href={loginHref} className={entryLinkClass}>
					Sign in
				</Link>
			</p>
		</div>
	);
};
