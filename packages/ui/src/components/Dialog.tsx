"use client";

import { classNames } from "@cap/utils";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { X } from "lucide-react";
import * as React from "react";

const Dialog = DialogPrimitive.Root;
const DialogTrigger = DialogPrimitive.Trigger;
const DialogPortal = DialogPrimitive.Portal;

const DialogOverlay = React.forwardRef<
	React.ElementRef<typeof DialogPrimitive.Overlay>,
	React.ComponentPropsWithoutRef<typeof DialogPrimitive.Overlay>
>(({ className, ...props }, ref) => (
	<DialogPrimitive.Overlay
		ref={ref}
		className={classNames("fixed inset-0 z-[500] bg-black/60", className)}
		{...props}
	/>
));
DialogOverlay.displayName = DialogPrimitive.Overlay.displayName;

type DialogContentProps = React.ComponentPropsWithoutRef<
	typeof DialogPrimitive.Content
> & {
	/**
	 * Suppress the built-in corner close button. For dialogs whose header packs
	 * its own controls onto that row and needs the close to sit with them rather
	 * than floating above.
	 */
	hideCloseButton?: boolean;
	overlayClassName?: string;
};

const DialogContent = React.forwardRef<
	React.ElementRef<typeof DialogPrimitive.Content>,
	DialogContentProps
>(
	(
		{
			className,
			children,
			hideCloseButton = false,
			overlayClassName,
			onOpenAutoFocus,
			onCloseAutoFocus,
			...props
		},
		ref,
	) => {
		// Most dialogs are opened from state rather than a DialogTrigger, so Radix
		// has nothing to hand focus back to on close. Remember what had focus
		// when the dialog opened and return there instead of to <body>.
		const returnFocusTo = React.useRef<HTMLElement | null>(null);
		const ownsOverflow = /(?:^|\s)(?:[\w-]+:)?overflow-/.test(className ?? "");

		return (
			<DialogPortal>
				<DialogOverlay
					className={classNames(
						"data-[state=open]:animate-fadeIn data-[state=closed]:animate-fadeOut motion-reduce:animate-none",
						overlayClassName,
					)}
				/>
				<div className="flex fixed inset-0 z-[501] justify-center items-center">
					<DialogPrimitive.Content
						ref={ref}
						data-cap-dialog=""
						// A plain fade, on the same keyframes as the overlay, so the two
						// read as one surface appearing rather than a panel travelling
						// into place. Keyed off data-state so closing animates too:
						// Radix keeps the node mounted while a CSS animation runs.
						// Below sm the dialog hangs from the top, so an on-screen
						// keyboard covers its footer rather than pushing its header
						// and close button off screen.
						className={classNames(
							"p-0 outline-none w-[calc(100%-32px)] max-w-md rounded-xl border shadow-lg bg-gray-2 border-gray-4 left-1/2 top-1/2 -translate-x-1/2 -translate-y-1/2 max-sm:top-4 max-sm:translate-y-0 data-[state=open]:animate-fadeIn data-[state=closed]:animate-fadeOut motion-reduce:animate-none",
							!ownsOverflow && "max-h-[calc(100dvh-32px)] overflow-y-auto",
							className,
						)}
						style={{ position: "fixed" }}
						onOpenAutoFocus={(event) => {
							const active = document.activeElement;
							returnFocusTo.current =
								active instanceof HTMLElement && active !== document.body
									? active
									: null;
							onOpenAutoFocus?.(event);
						}}
						onCloseAutoFocus={(event) => {
							onCloseAutoFocus?.(event);
							const target = returnFocusTo.current;
							returnFocusTo.current = null;
							if (event.defaultPrevented || !target?.isConnected) return;
							event.preventDefault();
							target.focus({ preventScroll: true });
						}}
						{...props}
					>
						{children}
						{!hideCloseButton && (
							<DialogPrimitive.Close
								data-cap-dialog-close=""
								className="hit absolute right-4 top-4 rounded-md text-gray-9 transition-colors duration-150 hover:text-gray-12 focus-ring disabled:pointer-events-none"
							>
								<X className="size-5" aria-hidden="true" />
								<span className="sr-only">Close</span>
							</DialogPrimitive.Close>
						)}
					</DialogPrimitive.Content>
				</div>
			</DialogPortal>
		);
	},
);
DialogContent.displayName = DialogPrimitive.Content.displayName;

type DialogHeaderProps = React.HTMLAttributes<HTMLDivElement> & {
	icon?: React.JSX.Element;
	description?: string;
};

const DialogHeader = ({
	className,
	icon,
	description,
	children,
	...props
}: DialogHeaderProps) => (
	<div
		data-cap-dialog-header=""
		className={classNames(
			"flex flex-row gap-3 items-center p-5 border-b border-gray-4",
			className,
		)}
		{...props}
	>
		{icon && (
			<div
				data-cap-dialog-icon=""
				className="flex shrink-0 justify-center items-center rounded-full border text-gray-12 border-gray-5 bg-gray-3 min-w-10 min-h-10 size-10"
			>
				{icon}
			</div>
		)}
		{/* pr-6 keeps the title clear of the corner close button. */}
		<div className="flex flex-col flex-1 pr-6 min-w-0">
			{children}
			{description && (
				<DialogPrimitive.Description className="text-sm text-gray-10">
					{description}
				</DialogPrimitive.Description>
			)}
		</div>
	</div>
);
DialogHeader.displayName = "DialogHeader";

const DialogFooter = ({
	className,
	...props
}: React.HTMLAttributes<HTMLDivElement>) => (
	<div
		data-cap-dialog-footer=""
		className={classNames(
			"flex flex-col-reverse gap-1 p-5 border-t border-gray-4 sm:flex-row sm:justify-end sm:space-x-2",
			className,
		)}
		{...props}
	/>
);
DialogFooter.displayName = "DialogFooter";

const DialogTitle = React.forwardRef<
	React.ElementRef<typeof DialogPrimitive.Title>,
	React.ComponentPropsWithoutRef<typeof DialogPrimitive.Title>
>(({ className, ...props }, ref) => (
	<DialogPrimitive.Title
		ref={ref}
		data-cap-dialog-title=""
		className={classNames("text-lg font-medium text-gray-12", className)}
		{...props}
	/>
));
DialogTitle.displayName = DialogPrimitive.Title.displayName;

const DialogDescription = React.forwardRef<
	React.ElementRef<typeof DialogPrimitive.Description>,
	React.ComponentPropsWithoutRef<typeof DialogPrimitive.Description>
>(({ className, ...props }, ref) => (
	<DialogPrimitive.Description
		ref={ref}
		className={classNames("p-5 text-sm text-gray-11", className)}
		{...props}
	/>
));
DialogDescription.displayName = DialogPrimitive.Description.displayName;

export {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	DialogTrigger,
};

export type { DialogHeaderProps };
