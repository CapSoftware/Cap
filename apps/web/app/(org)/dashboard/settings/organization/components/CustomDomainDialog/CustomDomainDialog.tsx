import {
	Button,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@cap/ui";
import { Organisation } from "@cap/web-domain";
import { useMutation } from "@tanstack/react-query";
import clsx from "clsx";
import { RefreshCw } from "lucide-react";
import { useRouter } from "next/navigation";
import {
	useCallback,
	useEffect,
	useLayoutEffect,
	useReducer,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { checkOrganizationDomain } from "@/actions/organization/check-domain";
import { removeOrganizationDomain } from "@/actions/organization/remove-domain";
import { updateDomain } from "@/actions/organization/update-domain";
import type { ConfettiRef } from "@/app/(org)/dashboard/_components/Confetti";
import { Confetti } from "@/app/(org)/dashboard/_components/Confetti";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { getClientErrorMessage } from "@/lib/client-error-message";
import { domainRevision } from "@/lib/domain-revision";
import { useDashboardContext } from "../../../../Contexts";
import DomainStep from "./DomainStep";
import { Stepper } from "./Stepper";
import SubscribeContent from "./SubscribeContent";
import SuccessStep from "./SuccessStep";
import {
	type DomainConfig,
	type StepAction,
	type StepConfig,
	type StepState,
	StepStatus,
} from "./types";
import VerifyStep from "./VerifyStep";

const STEP_CONFIGS: StepConfig[] = [
	{
		id: "domain",
		name: "Domain",
		description: "Enter your custom domain",
	},
	{
		id: "verify",
		name: "Verify",
		description: "Verify domain ownership",
	},
	{
		id: "success",
		name: "Done",
		description: "Domain setup complete",
	},
];

// Reducer
const stepReducer = (state: StepState, action: StepAction): StepState => {
	switch (action.type) {
		case "NEXT_STEP":
			return {
				...state,
				currentIndex: Math.min(state.currentIndex + 1, state.totalSteps - 1),
				errors: {},
			};

		case "PREV_STEP":
			return {
				...state,
				currentIndex: Math.max(state.currentIndex - 1, 0),
				errors: {},
			};

		case "GO_TO_STEP": {
			const targetIndex = action.payload;
			const canNavigate =
				targetIndex <= state.currentIndex || state.canNavigateBack;

			return canNavigate
				? {
						...state,
						currentIndex: Math.max(
							0,
							Math.min(targetIndex, state.totalSteps - 1),
						),
						errors: {},
					}
				: state;
		}

		case "SET_ERROR":
			return {
				...state,
				errors: {
					...state.errors,
					[action.payload.stepId]: action.payload.error,
				},
			};

		case "CLEAR_ERROR": {
			const newErrors = { ...state.errors };
			delete newErrors[action.payload];
			return {
				...state,
				errors: newErrors,
			};
		}

		case "RESET":
			return {
				...state,
				currentIndex: 0,
				errors: {},
			};

		default:
			return state;
	}
};

// Main Dialog Component
interface CustomDomainDialogProps {
	open: boolean;
	onClose: () => void;
	isVerified: boolean;
	setIsVerified: (value: boolean) => void;
	setShowUpgradeModal: (arg: boolean) => void;
}

const CustomDomainDialog = ({
	open,
	onClose,
	isVerified,
	setIsVerified,
	setShowUpgradeModal,
}: CustomDomainDialogProps) => {
	const { activeOrganization, user } = useDashboardContext();
	const [domain, setDomain] = useState(
		activeOrganization?.organization.customDomain || "",
	);
	const [domainConfig, setDomainConfig] = useState<DomainConfig | null>(null);
	const router = useRouter();
	const dialogRef = useRef<HTMLDivElement | null>(null);
	const confettiRef = useRef<ConfettiRef>(null);
	const verificationId = useRef(0);
	const checkDomainMutationRef = useRef<{
		mutate: (args: {
			orgId: string;
			showToasts: boolean;
			requestId: number;
			host: string;
			revision: string | null;
		}) => void;
		isPending: boolean;
	} | null>(null);

	const savedHost = activeOrganization?.organization.customDomain ?? null;
	const revision = domainRevision(activeOrganization?.organization.metadata);
	const previousHost = useRef({ savedHost, revision });
	const replacingWith = useRef<string | null>(null);

	const handleDomainChange = useCallback(() => {
		verificationId.current += 1;
		toast.error("The domain changed. Reopen setup to check it.");
		onClose();
		router.refresh();
	}, [onClose, router]);

	useLayoutEffect(
		() => () => {
			verificationId.current += 1;
		},
		[],
	);

	useLayoutEffect(() => {
		if (
			previousHost.current.savedHost === savedHost &&
			previousHost.current.revision === revision
		)
			return;
		previousHost.current = { savedHost, revision };
		if (
			replacingWith.current &&
			(savedHost === null || savedHost === replacingWith.current)
		) {
			if (savedHost) replacingWith.current = null;
			return;
		}
		handleDomainChange();
	}, [savedHost, revision, handleDomainChange]);

	const updateDomainMutation = useMutation({
		mutationFn: async ({
			domain,
			orgId,
			previous,
			revision,
			requestId,
		}: {
			domain: string;
			orgId: string;
			previous: string | null;
			revision: string | null;
			requestId: number;
		}) => {
			const id = Organisation.OrganisationId.make(orgId);
			if (previous) {
				const removed = await removeOrganizationDomain(id, previous, revision);
				if ("stale" in removed || requestId !== verificationId.current) {
					return { stale: true } as const;
				}
				return updateDomain(domain, id, removed.revision);
			}
			return updateDomain(domain, id, revision);
		},
		onSuccess: (data, { domain, requestId }) => {
			if (requestId !== verificationId.current) return;
			if (
				"stale" in data ||
				(data.status?.name && data.status.name !== domain)
			) {
				handleDomainChange();
				return;
			}
			setDomain(domain);
			setDomainConfig(data.config ?? null);
			dispatch({ type: "NEXT_STEP" });
			toast.success("Domain settings updated");
			router.refresh();
			setIsVerified(data.verified);
		},
		onError: (error, { requestId }) => {
			if (requestId !== verificationId.current) return;
			replacingWith.current = null;
			toast.error(
				getClientErrorMessage(error, "Failed to update domain settings"),
			);
			router.refresh();
		},
	});

	const checkDomainMutation = useMutation({
		mutationFn: async ({
			orgId,
			host,
			revision,
		}: {
			orgId: string;
			showToasts: boolean;
			requestId: number;
			host: string;
			revision: string | null;
		}) => {
			return checkOrganizationDomain(
				Organisation.OrganisationId.make(orgId),
				host,
				revision,
			);
		},
		onSuccess: (data, { showToasts, requestId, host }) => {
			if (requestId !== verificationId.current) return;
			if ("stale" in data) {
				handleDomainChange();
				return;
			}
			if (data.status?.name && data.status.name !== host) {
				if (showToasts)
					toast.error("The domain changed. Reopen setup to check it.");
				router.refresh();
				return;
			}
			if (data.error) {
				if (showToasts) toast.error("Could not check verification. Try again.");
				return;
			}
			setIsVerified(data.verified);
			setDomainConfig(data.config ?? null);

			if (data.verified) {
				router.refresh();
				dispatch({ type: "NEXT_STEP" });
			}

			if (showToasts) {
				if (data.verified) {
					toast.success("Domain is verified!");
				} else {
					toast.error(
						"Domain is not verified. Please check your DNS settings.",
					);
				}
			}
		},
		onError: (_error, { showToasts, requestId }) => {
			if (showToasts && requestId === verificationId.current) {
				toast.error("Failed to check domain verification");
			}
		},
	});

	checkDomainMutationRef.current = {
		mutate: checkDomainMutation.mutate,
		isPending: checkDomainMutation.isPending,
	};

	const [stepState, dispatch] = useReducer(stepReducer, {
		currentIndex: 0,
		totalSteps: STEP_CONFIGS.length,
		canNavigateBack: true,
		errors: {},
	});

	const steps = STEP_CONFIGS.map((config, index) => ({
		...config,
		status:
			index < stepState.currentIndex
				? StepStatus.COMPLETED
				: index === stepState.currentIndex
					? StepStatus.CURRENT
					: StepStatus.PENDING,
		hasError: !!stepState.errors[config.id],
	}));

	const currentStep = steps[stepState.currentIndex];

	const handleNext = useCallback(() => {
		dispatch({ type: "NEXT_STEP" });
	}, []);

	const handleStepClick = (index: number) => {
		verificationId.current += 1;
		dispatch({ type: "GO_TO_STEP", payload: index });
	};

	const handleReset = useCallback(() => {
		dispatch({ type: "RESET" });
		setDomain("");
	}, []);

	const handleClose = useCallback(() => {
		verificationId.current += 1;
		handleReset();
		onClose();
	}, [handleReset, onClose]);

	useEffect(() => {
		if (isVerified) {
			dispatch({ type: "GO_TO_STEP", payload: 2 });
		}
	}, [isVerified]);

	const checkVerification = useCallback(
		(showToasts = true) => {
			if (
				!activeOrganization?.organization.id ||
				!domain ||
				activeOrganization.organization.customDomain !== domain ||
				checkDomainMutationRef.current?.isPending
			)
				return;

			verificationId.current += 1;
			checkDomainMutationRef.current?.mutate({
				orgId: activeOrganization.organization.id,
				showToasts,
				requestId: verificationId.current,
				host: domain,
				revision,
			});
		},
		[
			activeOrganization?.organization.id,
			activeOrganization?.organization.customDomain,
			revision,
			domain,
		],
	);

	if (!currentStep) {
		return null;
	}

	const handleDomainSubmit = async () => {
		if (!domain.trim()) {
			dispatch({
				type: "SET_ERROR",
				payload: { stepId: "domain", error: "Domain is required" },
			});
			return;
		}

		if (domain === activeOrganization?.organization.customDomain) {
			return handleNext();
		}

		const cleanDomain = (input: string) => {
			if (!input) return "";

			if (input === "cap.so" || input === "cap.link") {
				return "";
			}

			const withoutProtocol = input.replace(/^(https?:\/\/)?(www\.)?/i, "");
			const parts = withoutProtocol.split("/");
			const domain = parts[0] || "";
			const withoutQuery = domain.split("?")[0] || "";
			const withoutHash = withoutQuery.split("#")[0] || "";
			const cleanedDomain = withoutHash.trim().toLowerCase();

			const hasTLD =
				/^(?:[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?\.)+[a-zA-Z]{2,}$/.test(
					cleanedDomain,
				);

			return hasTLD ? cleanedDomain : "";
		};

		const cleanedDomain = cleanDomain(domain);
		if (!cleanedDomain) {
			dispatch({
				type: "SET_ERROR",
				payload: { stepId: "domain", error: "Please enter a valid domain" },
			});
			return;
		}

		dispatch({ type: "CLEAR_ERROR", payload: "domain" });
		setDomain(cleanedDomain);
		if (cleanedDomain === activeOrganization?.organization.customDomain) {
			return handleNext();
		}

		if (!activeOrganization?.organization.id) return;
		replacingWith.current = cleanedDomain;
		verificationId.current += 1;
		updateDomainMutation.mutate({
			domain: cleanedDomain,
			orgId: activeOrganization.organization.id,
			previous: savedHost,
			revision,
			requestId: verificationId.current,
		});
	};

	return (
		<>
			{stepState.currentIndex === 2 && (
				<Confetti
					ref={confettiRef}
					className="absolute inset-0 w-full h-full z-[600] pointer-events-none"
					options={{
						particleCount: 150,
						spread: 120,
						origin: { x: 0.5, y: 0.5 },
					}}
				/>
			)}
			<Dialog open={open} onOpenChange={(open) => !open && handleClose()}>
				<DialogContent ref={dialogRef}>
					<DialogHeader description="Use your own domain for share links.">
						<DialogTitle>Custom domain</DialogTitle>
					</DialogHeader>

					<Stepper
						steps={steps}
						onStepClick={isVerified ? undefined : handleStepClick}
					/>

					<div className="relative w-full h-full">
						{!user.isPro && <SubscribeContent />}

						<div className="p-5">
							{/* Domain Step */}
							{currentStep.id === "domain" && (
								<DomainStep
									domain={domain}
									setDomain={setDomain}
									submitLoading={updateDomainMutation.isPending}
									onSubmit={handleDomainSubmit}
									error={stepState.errors.domain}
									onClearError={() =>
										dispatch({ type: "CLEAR_ERROR", payload: "domain" })
									}
								/>
							)}

							{/* Verify Step */}
							{currentStep.id === "verify" && (
								<VerifyStep
									domain={domain}
									initialConfigLoading={
										checkDomainMutation.isPending && domainConfig === null
									}
									domainConfig={domainConfig}
									checkVerification={checkVerification}
									isVerified={isVerified}
								/>
							)}

							{/* Success Step */}
							{currentStep.id === "success" && <SuccessStep domain={domain} />}
						</div>
					</div>

					<DialogFooter>
						<AppButton
							type="button"
							variant="secondary"
							className="[@media(pointer:coarse)]:h-10"
							onClick={handleClose}
						>
							{currentStep.id === "domain" ? "Cancel" : "Close"}
						</AppButton>
						{currentStep.id === "verify" && (
							<AppButton
								type="button"
								variant="primary"
								onClick={() => checkVerification()}
								disabled={checkDomainMutation.isPending}
								className="[@media(pointer:coarse)]:h-10"
							>
								<Icon
									className={clsx(
										checkDomainMutation.isPending && "motion-safe:animate-spin",
									)}
									icon={RefreshCw}
									size={14}
								/>
								Check status
							</AppButton>
						)}

						{currentStep.id === "domain" &&
							(user.isPro ? (
								<Button
									onClick={handleDomainSubmit}
									size="sm"
									spinner={updateDomainMutation.isPending}
									spinnerColor="currentColor"
									spinnerBorderColor="rgba(128,128,128,0.25)"
									disabled={updateDomainMutation.isPending || !domain.trim()}
									variant="primary"
								>
									Next
								</Button>
							) : (
								<AppButton
									variant="primary"
									className="[@media(pointer:coarse)]:h-10"
									onClick={() => {
										setShowUpgradeModal(true);
										handleClose();
									}}
								>
									Upgrade to Cap Pro
								</AppButton>
							))}
					</DialogFooter>
				</DialogContent>
			</Dialog>
		</>
	);
};

export default CustomDomainDialog;
