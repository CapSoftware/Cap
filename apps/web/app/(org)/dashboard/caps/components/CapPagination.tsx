import {
	buttonVariants,
	Pagination,
	PaginationContent,
	PaginationEllipsis,
	PaginationItem,
} from "@cap/ui";
import { classNames } from "@cap/utils";
import { ChevronLeft, ChevronRight } from "lucide-react";
import Link from "next/link";
import { getPaginationItems } from "./pagination-items";

interface CapPaginationProps {
	currentPage: number;
	totalPages: number;
	hrefForPage?: (page: number) => string;
}

// The dashboard is a client-rendered shell, so page changes go through next/link:
// a plain anchor would reload the whole document and remount the shell on every
// page click (#2305).
const pageLinkClass = (isActive: boolean, hover = "hover:bg-gray-3") =>
	classNames(
		buttonVariants({ variant: isActive ? "dark" : "white", size: "md" }),
		"h-10 min-w-10",
		isActive ? undefined : hover,
	);

export const CapPagination: React.FC<CapPaginationProps> = ({
	currentPage,
	totalPages,
	hrefForPage = (page) => `/dashboard/caps?page=${page}`,
}) => {
	return (
		<Pagination>
			<PaginationContent className="flex-wrap">
				{currentPage > 1 && (
					<PaginationItem>
						<Link
							aria-label="Go to previous page"
							className={pageLinkClass(
								false,
								"gap-1 pl-2.5 bg-transparent hover:bg-gray-4",
							)}
							href={hrefForPage(currentPage - 1)}
						>
							<ChevronLeft className="size-4" />
							<p className="text-sm text-gray-12">Previous</p>
						</Link>
					</PaginationItem>
				)}
				{getPaginationItems(currentPage, totalPages).map((item) =>
					typeof item === "string" ? (
						<PaginationEllipsis key={item} />
					) : (
						<PaginationItem key={item}>
							<Link
								aria-current={item === currentPage ? "page" : undefined}
								className={pageLinkClass(item === currentPage)}
								href={hrefForPage(item)}
							>
								{item}
							</Link>
						</PaginationItem>
					),
				)}
				{currentPage < totalPages && (
					<PaginationItem>
						<Link
							aria-label="Go to next page"
							className={pageLinkClass(
								false,
								"gap-1 pr-2.5 bg-transparent hover:bg-gray-4",
							)}
							href={hrefForPage(currentPage + 1)}
						>
							<p className="text-sm text-gray-12">Next</p>
							<ChevronRight className="size-4" />
						</Link>
					</PaginationItem>
				)}
			</PaginationContent>
		</Pagination>
	);
};
