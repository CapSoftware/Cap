import { Input } from "@cap/ui";
import clsx from "clsx";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";

interface DomainStepProps {
	domain: string;
	setDomain: (domain: string) => void;
	onSubmit: () => void;
	error?: string;
	submitLoading?: boolean;
	onClearError: () => void;
}

const DomainStep = ({
	domain,
	setDomain,
	onSubmit,
	error,
	onClearError,
	submitLoading,
}: DomainStepProps) => {
	const { user } = useDashboardContext();
	const handleInputChange = (e: React.ChangeEvent<HTMLInputElement>) => {
		setDomain(e.target.value);
		if (error) {
			onClearError();
		}
	};

	return (
		<div className="space-y-1.5">
			<label
				htmlFor="customDomain"
				className="block font-medium text-ui text-fg-1"
			>
				Your domain
			</label>
			<Input
				type="text"
				id="customDomain"
				placeholder="caps.yourdomain.com"
				value={domain}
				disabled={!user.isPro || submitLoading}
				className={clsx(error && "border-app-danger focus:border-app-danger")}
				onChange={handleInputChange}
				onKeyDown={(e) => e.key === "Enter" && onSubmit()}
			/>
			{error ? (
				<p className="text-caption text-app-danger-text">{error}</p>
			) : (
				<p className="text-caption text-fg-2">Use a subdomain you own.</p>
			)}
		</div>
	);
};

export default DomainStep;
