import { Input } from "@cap/ui";
import clsx from "clsx";
import { useEffect, useId, useRef } from "react";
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
	const input = useRef<HTMLInputElement>(null);
	const inputId = useId();
	const hintId = useId();
	useEffect(() => {
		input.current?.focus();
	}, []);

	const handleInputChange = (e: React.ChangeEvent<HTMLInputElement>) => {
		setDomain(e.target.value);
		if (error) {
			onClearError();
		}
	};

	return (
		<div className="space-y-1.5">
			<label htmlFor={inputId} className="block font-medium text-ui text-fg-1">
				Your domain
			</label>
			<Input
				ref={input}
				type="text"
				id={inputId}
				autoCapitalize="none"
				spellCheck={false}
				aria-invalid={!!error}
				aria-describedby={hintId}
				placeholder="caps.yourdomain.com"
				value={domain}
				disabled={!user.isPro || submitLoading}
				className={clsx(error && "border-app-danger focus:border-app-danger")}
				onChange={handleInputChange}
				onKeyDown={(e) => e.key === "Enter" && onSubmit()}
			/>
			{error ? (
				<p
					id={hintId}
					role="alert"
					className="text-caption text-app-danger-text"
				>
					{error}
				</p>
			) : (
				<p id={hintId} className="text-caption text-fg-2">
					Use a subdomain you own.
				</p>
			)}
		</div>
	);
};

export default DomainStep;
