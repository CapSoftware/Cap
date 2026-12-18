import { LoadingSpinner } from "@cap/ui";
import clsx from "clsx";
import { Check, Copy } from "lucide-react";
import { Fragment, type ReactNode, useEffect, useState } from "react";
import { toast } from "sonner";
import { parse } from "tldts";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { Icon } from "@/components/app-ui/icon";
import type { DomainConfig, DomainVerification } from "./types";

interface VerifyStepProps {
	domain: string;
	domainConfig?: DomainConfig | null;
	isVerified?: boolean;
	checkVerification: (showToasts?: boolean) => void;
	initialConfigLoading: boolean;
}

const POLL_INTERVAL = 5000;

const TXTDomainValueHandler = (record: DomainVerification, domain: string) => {
	if (!record.domain) return "@";
	if (record.domain === domain) return "@";
	const suffix = `.${domain}`;
	if (record.domain.endsWith(suffix)) {
		return record.domain.replace(suffix, "") || "@";
	}
	return record.domain;
};

const VerifyStep = ({
	domain,
	domainConfig,
	isVerified,
	checkVerification,
	initialConfigLoading,
}: VerifyStepProps) => {
	const [copiedField, setCopiedField] = useState<string | null>(null);
	const { activeOrganization } = useDashboardContext();

	const recommendedCnames = domainConfig?.recommendedCNAME || [];
	const recommendedIPv4 = domainConfig?.recommendedIPv4 || [];
	const recommendedARecord = domainConfig?.requiredAValue;
	const currentCnames = domainConfig?.cnames || [];
	const currentAValues = domainConfig?.currentAValues || [];
	const verificationRecords = domainConfig?.verification || [];

	const hasRecommendedCNAME = recommendedCnames.length > 0;
	const hasTXTVerification = verificationRecords.length > 0;

	const getRecommendedAValues = () => {
		if (recommendedARecord) return [recommendedARecord];

		if (recommendedIPv4.length > 0) {
			const sortedIPv4 = recommendedIPv4.sort((a, b) => a.rank - b.rank);
			const primaryRecommendation = sortedIPv4[0];

			if (!primaryRecommendation) return [];

			if (Array.isArray(primaryRecommendation.value)) {
				return primaryRecommendation.value;
			}
			return [primaryRecommendation.value];
		}

		return [];
	};

	const isSubdomain = (raw: string): boolean => {
		// Normalize and extract host (no scheme, path, port, or trailing dot)
		const input =
			raw
				.trim()
				.replace(/^https?:\/\//i, "")
				.split("/")[0] ?? "";
		if (!input) return false;
		const host = (input.replace(/\.$/, "").split(":")[0] || "").toLowerCase();
		try {
			// Prefer PSL-backed parsing for correctness (e.g., co.uk, com.au)
			const { subdomain } = parse(host);
			return Boolean(subdomain);
		} catch {
			// Fallback: conservative heuristic
			const parts = host.split(".");
			return parts.length > 2;
		}
	};
	const recommendedAValues = getRecommendedAValues();

	// Check if DNS records are already correctly configured
	const aRecordConfigured =
		recommendedAValues.length > 0 &&
		recommendedAValues.some((ip) => currentAValues.includes(ip));
	const cnameConfigured =
		recommendedCnames.length > 0 &&
		recommendedCnames.some((rec) => currentCnames.includes(rec.value));
	const showARecord =
		recommendedAValues.length > 0 && !aRecordConfigured && !isSubdomain(domain);
	const showCNAMERecord =
		hasRecommendedCNAME && !cnameConfigured && isSubdomain(domain);
	const showTXTRecord = hasTXTVerification && !isVerified;

	const showFallbackRecords =
		!showTXTRecord &&
		!showARecord &&
		!showCNAMERecord &&
		!aRecordConfigured &&
		!cnameConfigured;
	const fallbackIsSubdomain = isSubdomain(domain);
	const recordCount = [
		showTXTRecord,
		showARecord,
		showCNAMERecord,
		showFallbackRecords,
	].filter(Boolean).length;

	const handleCopy = async (text: string, fieldId: string) => {
		try {
			await navigator.clipboard.writeText(text);
			setCopiedField(fieldId);
			setTimeout(() => setCopiedField(null), 2000);
			toast.success("Copied to clipboard");
		} catch {
			toast.error("Failed to copy to clipboard");
		}
	};

	useEffect(() => {
		let interval: NodeJS.Timeout;
		if (activeOrganization?.organization.customDomain && !isVerified) {
			checkVerification(false);

			interval = setInterval(() => {
				checkVerification(false);
			}, POLL_INTERVAL);
		}

		return () => {
			clearInterval(interval);
		};
	}, [
		activeOrganization?.organization.customDomain,
		isVerified,
		checkVerification,
	]);

	const copyButton = (value: string, fieldId: string) => (
		<button
			type="button"
			onClick={() => handleCopy(value, fieldId)}
			className="flex justify-center items-center rounded-md transition-colors duration-150 size-7 shrink-0 text-fg-3 hover:bg-app-hover hover:text-fg-1 focus-ring"
			title="Copy to clipboard"
		>
			{copiedField === fieldId ? (
				<Icon icon={Check} size={14} className="text-green-11" />
			) : (
				<Icon icon={Copy} size={14} />
			)}
		</button>
	);

	const valueWell = (value: string, fieldId: string) => (
		<div className="flex flex-1 gap-1.5 justify-between items-center py-1 pr-1 pl-2.5 min-w-0 rounded-lg bg-app-sunken">
			<code className="break-all text-caption text-fg-1">{value}</code>
			{copyButton(value, fieldId)}
		</div>
	);

	return (
		<div className="space-y-5">
			<p className="text-body text-fg-2">
				{isVerified ? (
					<>
						<span className="font-medium text-fg-1">{domain}</span> is verified.
					</>
				) : (
					<>
						Add {recordCount === 1 ? "this record" : "these records"} for{" "}
						<span className="font-medium break-all text-fg-1">{domain}</span> at
						your DNS provider. We check it every few seconds.
					</>
				)}
			</p>

			{initialConfigLoading && !domainConfig ? (
				<div className="flex justify-center items-center w-full h-20">
					<LoadingSpinner size={28} />
				</div>
			) : !isVerified && !domainConfig ? (
				<p className="text-body text-fg-2">
					We couldn't load the DNS records for this domain. Use Check status to
					try again.
				</p>
			) : (
				!isVerified &&
				domainConfig && (
					<div className="flex flex-col divide-y divide-app-line">
						{/*TXT record configuration for Verification */}
						{showTXTRecord && (
							<RecordSection title="TXT record">
								{verificationRecords.map((record, index) => (
									<Fragment key={index.toString()}>
										<RecordField label="Type">
											{record.type || "TXT"}
										</RecordField>
										<RecordField label="Name">
											<code className="break-all text-caption text-fg-1">
												{TXTDomainValueHandler(record, domain)}
											</code>
										</RecordField>
										<RecordField label="Value">
											{valueWell(record.value, `txt-record-${index}`)}
										</RecordField>
									</Fragment>
								))}
							</RecordSection>
						)}

						{/* A Record Configuration */}
						{showARecord && (
							<RecordSection title="A record">
								{currentAValues.length > 0 && (
									<RecordField label="Current">
										<div className="space-y-1">
											{currentAValues.map((value, index) => (
												<CurrentValue
													key={`a-${index.toString()}`}
													value={value}
													correct={recommendedAValues.includes(value)}
												/>
											))}
										</div>
									</RecordField>
								)}
								<RecordField label="Type">A</RecordField>
								<RecordField label="Name">@ (or leave blank)</RecordField>
								<RecordField label="Value">
									<div className="space-y-2">
										{recommendedAValues.map((ipAddress, index) => (
											<div
												key={`ip-${index.toString()}`}
												className="flex gap-2 items-center"
											>
												{valueWell(ipAddress, `a-record-${index}`)}
												{index === 0 && recommendedAValues.length > 1 && (
													<span className="text-caption text-fg-2">
														Primary
													</span>
												)}
											</div>
										))}
									</div>
								</RecordField>
							</RecordSection>
						)}

						{/* CNAME Record Configuration */}
						{showCNAMERecord && (
							<RecordSection title="CNAME record">
								{currentCnames.length > 0 && (
									<RecordField label="Current">
										<div className="space-y-1">
											{currentCnames.map((value, index) => (
												<CurrentValue
													key={`cname-${index.toString()}`}
													value={value}
													correct={recommendedCnames.some(
														(rec) => rec.value === value,
													)}
												/>
											))}
										</div>
									</RecordField>
								)}
								<RecordField label="Type">CNAME</RecordField>
								<RecordField label="Name">
									<code className="break-all text-caption text-fg-1">
										{domain.split(".").length > 2 ? domain.split(".")[0] : "@"}
									</code>
								</RecordField>
								{/* Show ranked CNAME options */}
								{recommendedCnames
									.sort((a, b) => a.rank - b.rank)
									.map((cname, index) => (
										<RecordField
											key={cname.rank}
											label={index === 0 ? "Value" : `Option ${index + 1}`}
										>
											{valueWell(cname.value, `cname-${cname.rank}`)}
										</RecordField>
									))}
							</RecordSection>
						)}

						{showFallbackRecords && (
							<RecordSection
								title={fallbackIsSubdomain ? "CNAME record" : "A record"}
							>
								<RecordField label="Type">
									{fallbackIsSubdomain ? "CNAME" : "A"}
								</RecordField>
								<RecordField label="Name">
									<code className="break-all text-caption text-fg-1">
										{fallbackIsSubdomain ? domain.split(".")[0] : "@"}
									</code>
								</RecordField>
								<RecordField label="Value">
									{valueWell(
										fallbackIsSubdomain
											? "cname.vercel-dns.com"
											: "76.76.21.21",
										"fallback-record",
									)}
								</RecordField>
							</RecordSection>
						)}
					</div>
				)
			)}
		</div>
	);
};

const RecordSection = ({
	title,
	children,
}: {
	title: string;
	children: ReactNode;
}) => (
	<section className="py-4 first:pt-0 last:pb-0">
		<h3 className="mb-2 font-medium text-ui text-fg-1">{title}</h3>
		<dl className="grid grid-cols-[64px_minmax(0,1fr)] gap-x-3 gap-y-2 items-center">
			{children}
		</dl>
	</section>
);

const RecordField = ({
	label,
	children,
}: {
	label: string;
	children: ReactNode;
}) => (
	<>
		<dt className="text-ui text-fg-2">{label}</dt>
		<dd className="min-w-0 text-ui text-fg-1">{children}</dd>
	</>
);

const CurrentValue = ({
	value,
	correct,
}: {
	value: string;
	correct: boolean;
}) => (
	<div
		className={clsx(
			"flex gap-2 items-center text-caption",
			correct ? "text-green-11" : "text-app-danger-text",
		)}
	>
		<code className="break-all">{value}</code>
		{correct && <span>Correct</span>}
	</div>
);

export default VerifyStep;
