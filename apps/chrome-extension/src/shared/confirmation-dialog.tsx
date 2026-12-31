import { CornerDownLeft, type LucideIcon } from "lucide-react";
import { useId, useLayoutEffect, useRef } from "react";
import { isPlainKeyPress } from "./primary-action";

export function ConfirmationDialog({
	icon: Icon,
	title,
	message,
	confirmLabel,
	onDismiss,
	onConfirm,
}: {
	icon: LucideIcon;
	title: string;
	message: string;
	confirmLabel: string;
	onDismiss: () => void;
	onConfirm: () => void;
}) {
	const titleId = useId();
	const descriptionId = useId();
	const dialog = useRef<HTMLDialogElement>(null);
	const confirm = useRef<HTMLButtonElement>(null);
	const cancel = useRef<HTMLButtonElement>(null);

	useLayoutEffect(() => {
		const element = dialog.current;
		element?.showModal();
		confirm.current?.focus({ preventScroll: true });
		return () => element?.close();
	}, []);

	const accept = () => {
		dialog.current?.close();
		onConfirm();
	};

	return (
		<dialog
			ref={dialog}
			className="cap-extension-confirm-card"
			role="alertdialog"
			aria-labelledby={titleId}
			aria-describedby={descriptionId}
			onCancel={onDismiss}
			onClick={(event) => {
				if (event.target === event.currentTarget) onDismiss();
			}}
			onKeyDown={(event) => {
				if (event.key !== "Enter" && event.key !== "Escape") return;
				event.stopPropagation();
				event.preventDefault();
				if (!isPlainKeyPress(event.nativeEvent)) return;
				if (event.key === "Escape" || event.target === cancel.current)
					onDismiss();
				else accept();
			}}
		>
			<div className="cap-confirm-content">
				<div className="cap-confirm-mark" aria-hidden>
					<Icon size={25} strokeWidth={2.3} />
				</div>
				<h2 id={titleId}>{title}</h2>
				<p id={descriptionId}>{message}</p>
				<div className="cap-confirm-actions">
					<button
						ref={cancel}
						type="button"
						aria-keyshortcuts="Escape"
						onClick={onDismiss}
					>
						Cancel
						<kbd aria-hidden>Esc</kbd>
					</button>
					<button
						ref={confirm}
						className="is-primary"
						type="button"
						aria-keyshortcuts="Enter"
						onClick={accept}
					>
						{confirmLabel}
						<kbd aria-hidden>
							<CornerDownLeft size={13} />
						</kbd>
					</button>
				</div>
			</div>
		</dialog>
	);
}
