import {
	Pagination,
	PaginationContent,
	PaginationEllipsis,
	PaginationItem,
} from "@cap/ui";
import clsx from "clsx";
import { ChevronLeft, ChevronRight } from "lucide-react";
import { Icon } from "@/components/app-ui/icon";
import { getPaginationItems } from "./pagination-items";

interface CapPaginationProps {
	currentPage: number;
	totalPages: number;
	hrefForPage?: (page: number) => string;
}

const itemClass =
	"inline-flex gap-1 justify-center items-center px-2.5 h-8 font-medium rounded-lg transition-colors duration-150 min-w-8 text-ui tabular-nums focus-ring max-sm:h-10 max-sm:min-w-10 [@media(pointer:coarse)]:h-10 [@media(pointer:coarse)]:min-w-10";
const restingClass = "text-fg-2 hover:bg-app-hover hover:text-fg-1";
const currentClass =
	"bg-app-raised text-fg-1 ring-1 ring-app-line shadow-app-xs";

export const CapPagination: React.FC<CapPaginationProps> = ({
	currentPage,
	totalPages,
	hrefForPage = (page) => `/dashboard/caps?page=${page}`,
}) => {
	return (
		<Pagination>
			<PaginationContent className="flex-wrap gap-1 justify-center">
				{currentPage > 1 && (
					<PaginationItem>
						<a
							aria-label="Go to previous page"
							href={hrefForPage(currentPage - 1)}
							className={clsx(itemClass, restingClass, "max-sm:px-0")}
						>
							<Icon icon={ChevronLeft} size={16} />
							<span className="max-sm:sr-only">Previous</span>
						</a>
					</PaginationItem>
				)}
				{getPaginationItems(currentPage, totalPages).map((item) =>
					typeof item === "string" ? (
						<PaginationItem key={item}>
							<PaginationEllipsis className="w-6 text-fg-3 max-sm:h-10" />
						</PaginationItem>
					) : (
						<PaginationItem key={item}>
							<a
								href={hrefForPage(item)}
								aria-current={item === currentPage ? "page" : undefined}
								className={clsx(
									itemClass,
									item === currentPage ? currentClass : restingClass,
								)}
							>
								{item}
							</a>
						</PaginationItem>
					),
				)}
				{currentPage < totalPages && (
					<PaginationItem>
						<a
							aria-label="Go to next page"
							href={hrefForPage(currentPage + 1)}
							className={clsx(itemClass, restingClass, "max-sm:px-0")}
						>
							<span className="max-sm:sr-only">Next</span>
							<Icon icon={ChevronRight} size={16} />
						</a>
					</PaginationItem>
				)}
			</PaginationContent>
		</Pagination>
	);
};
