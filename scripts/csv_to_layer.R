#!/usr/bin/env Rscript
# Convert a CSV with coordinate columns into a GeoPackage layer.
#
# Called by the GeoverseGIS toolbox. Works standalone too:
#
#   Rscript csv_to_layer.R --input sites.csv --output sites.gpkg \
#       [--x lon] [--y lat] [--crs 4326] [--layer sites] [--sep auto]
#
# Coordinate columns are guessed when not given, using the same vocabulary
# as the rest of GeoverseGIS, including Indonesian column names.

sf_error <- tryCatch({
  suppressWarnings(suppressMessages(loadNamespace("sf")))
  NULL
}, error = function(e) conditionMessage(e))
if (!is.null(sf_error)) {
  if (nzchar(system.file(package = "sf"))) {
    cat("ERROR: sf is installed but cannot load:\n", sf_error, "\n")
    cat("Rebuild the incompatible R dependencies for your current R version.\n")
  } else {
    cat("ERROR: the sf package is not installed.\n")
    cat("  In R, run: install.packages(\"sf\")\n")
    cat("  On Debian or Ubuntu: sudo apt install r-cran-sf\n")
  }
  quit(status = 2)
}

args <- commandArgs(trailingOnly = TRUE)
get_arg <- function(flag, default = NULL) {
  hit <- which(args == flag)
  if (!length(hit) || hit[1] == length(args)) return(default)
  args[hit[1] + 1]
}

input  <- get_arg("--input")
output <- get_arg("--output")
if (is.null(input) || is.null(output)) {
  cat("ERROR: --input and --output are required\n")
  quit(status = 2)
}
if (!file.exists(input)) {
  cat(sprintf("ERROR: %s does not exist\n", input))
  quit(status = 2)
}

x_col  <- get_arg("--x")
y_col  <- get_arg("--y")
crs    <- as.integer(get_arg("--crs", "4326"))
lname  <- get_arg("--layer", tools::file_path_sans_ext(basename(output)))
sep_in <- get_arg("--sep", "auto")

x_names <- c("lon", "long", "lng", "longitude", "x", "easting", "east",
             "bujur", "garisbujur", "gb", "coordx", "xcoord", "londd",
             "decimallongitude")
y_names <- c("lat", "latitude", "y", "northing", "north", "lintang",
             "garislintang", "gl", "coordy", "ycoord", "latdd",
             "decimallatitude")

normalise <- function(s) tolower(gsub("[^A-Za-z0-9]", "", s))

guess <- function(cols, candidates) {
  n <- normalise(cols)
  hit <- which(n %in% candidates)
  if (length(hit)) return(cols[hit[1]])
  for (cand in candidates[nchar(candidates) >= 3]) {
    hit <- which(grepl(cand, n, fixed = TRUE))
    if (length(hit)) return(cols[hit[1]])
  }
  NULL
}

# Delimiter detection. Semicolons dominate wherever the decimal separator is
# a comma; assuming a comma there splits every coordinate in half.
first <- readLines(input, n = 1, warn = FALSE)
if (!length(first) || !nzchar(first)) {
  cat("ERROR: the file is empty\n")
  quit(status = 2)
}
if (identical(sep_in, "auto")) {
  counts <- sapply(c(";", "\t", ",", "|"),
                   function(d) lengths(regmatches(first, gregexpr(d, first, fixed = TRUE))))
  sep <- names(counts)[which.max(counts)]
  if (max(counts) == 0) sep <- ","
} else {
  sep <- sep_in
}
dec <- if (identical(sep, ";")) "," else "."

df <- utils::read.csv(input, sep = sep, dec = dec, stringsAsFactors = FALSE,
                      check.names = FALSE, fileEncoding = "UTF-8-BOM")
if (!nrow(df)) {
  cat("ERROR: the file has a header but no rows\n")
  quit(status = 2)
}
cols <- names(df)

if (is.null(x_col)) x_col <- guess(cols, x_names)
if (is.null(y_col)) y_col <- guess(cols, y_names)
if (is.null(x_col) || is.null(y_col)) {
  cat(sprintf("ERROR: could not find coordinate columns among: %s\n",
              paste(cols, collapse = ", ")))
  cat("  Pass them explicitly, e.g. --x lon --y lat\n")
  quit(status = 2)
}
if (!(x_col %in% cols) || !(y_col %in% cols)) {
  cat(sprintf("ERROR: no column named %s or %s\n", x_col, y_col))
  quit(status = 2)
}

to_num <- function(v) {
  if (is.numeric(v)) return(v)
  suppressWarnings(as.numeric(gsub(",", ".", trimws(as.character(v)))))
}
df[[x_col]] <- to_num(df[[x_col]])
df[[y_col]] <- to_num(df[[y_col]])

total <- nrow(df)
bad <- is.na(df[[x_col]]) | is.na(df[[y_col]])
df <- df[!bad, , drop = FALSE]
if (!nrow(df)) {
  cat("ERROR: no rows had usable coordinates\n")
  quit(status = 2)
}

# A geographic CRS with coordinates outside its own domain is almost always
# a swapped pair, which is worth saying out loud rather than plotting in the
# Gulf of Guinea.
if (crs == 4326) {
  if (any(abs(df[[x_col]]) > 180) || any(abs(df[[y_col]]) > 90)) {
    cat(sprintf("WARNING: values fall outside longitude/latitude range; are %s and %s swapped, or is the CRS not 4326?\n",
                x_col, y_col))
  }
}

geo <- sf::st_as_sf(df, coords = c(x_col, y_col), crs = crs, remove = FALSE)
sf::st_write(geo, output, layer = lname, driver = "GPKG",
             delete_dsn = TRUE, quiet = TRUE)

if (sum(bad)) {
  cat(sprintf("WARNING: %d of %d rows had unusable coordinates and were dropped\n",
              sum(bad), total))
}
bb <- sf::st_bbox(geo)
cat(sprintf("Wrote %d points to %s (layer %s, EPSG:%d) using columns %s/%s, delimiter '%s'\n",
            nrow(df), output, lname, crs, x_col, y_col,
            if (identical(sep, "\t")) "\\t" else sep))
cat(sprintf("Extent: %.6f %.6f %.6f %.6f\n", bb["xmin"], bb["ymin"], bb["xmax"], bb["ymax"]))
