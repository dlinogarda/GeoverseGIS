# Loaded into the R console when GeoverseGIS starts it.
#
# Defines geoverse_show(), which turns a data frame or an sf object into a
# layer on the map. The handoff is a marker line on stdout: the host watches
# for it, loads the file, and never prints the marker itself.

.geoverse <- new.env()
.geoverse$marker <- "@@GEOVERSEGIS:"
.geoverse$dir <- Sys.getenv("GEOVERSEGIS_HANDOFF", unset = tempdir())
.geoverse$n <- 0L

.geoverse$emit <- function(verb, arg) {
  cat(paste0(.geoverse$marker, verb, " ", arg, "\n"))
  flush.console()
  invisible(NULL)
}

.geoverse$next_path <- function(name) {
  .geoverse$n <- .geoverse$n + 1L
  safe <- gsub("[^A-Za-z0-9._-]", "_", name)
  file.path(.geoverse$dir, sprintf("%s_%02d.gpkg", safe, .geoverse$n))
}

# Column-name guessing, deliberately the same vocabulary the host uses so a
# file that works in the CSV tool also works here.
.geoverse$x_names <- c("lon", "long", "lng", "longitude", "x", "easting",
                       "east", "bujur", "garisbujur", "gb", "coordx",
                       "xcoord", "londd", "decimallongitude")
.geoverse$y_names <- c("lat", "latitude", "y", "northing", "north",
                       "lintang", "garislintang", "gl", "coordy",
                       "ycoord", "latdd", "decimallatitude")

.geoverse$normalise <- function(s) tolower(gsub("[^A-Za-z0-9]", "", s))

.geoverse$guess <- function(cols, candidates) {
  n <- .geoverse$normalise(cols)
  hit <- which(n %in% candidates)
  if (length(hit)) return(cols[hit[1]])
  long <- candidates[nchar(candidates) >= 3]
  for (cand in long) {
    hit <- which(grepl(cand, n, fixed = TRUE))
    if (length(hit)) return(cols[hit[1]])
  }
  NULL
}

#' Send a table or an sf object to the GeoverseGIS map.
#'
#' @param data a data.frame, tibble or sf object
#' @param x,y   coordinate column names; guessed when omitted
#' @param crs   EPSG code of those coordinates (default 4326)
#' @param name  layer name
geoverse_show <- function(data, x = NULL, y = NULL, crs = 4326, name = "r_layer") {
  if (!requireNamespace("sf", quietly = TRUE)) {
    .geoverse$emit("MESSAGE",
      "The sf package is not installed. Run: install.packages(\"sf\")")
    stop("sf is required by geoverse_show()", call. = FALSE)
  }

  if (inherits(data, "sf")) {
    geo <- data
  } else {
    data <- as.data.frame(data)
    if (!nrow(data)) stop("geoverse_show(): the table has no rows", call. = FALSE)
    cols <- names(data)
    if (is.null(x)) x <- .geoverse$guess(cols, .geoverse$x_names)
    if (is.null(y)) y <- .geoverse$guess(cols, .geoverse$y_names)
    if (is.null(x) || is.null(y)) {
      stop(sprintf(
        "geoverse_show(): could not find coordinate columns in: %s\n  pass them, e.g. geoverse_show(df, x = \"lon\", y = \"lat\")",
        paste(cols, collapse = ", ")), call. = FALSE)
    }
    if (!x %in% cols || !y %in% cols) {
      stop(sprintf("geoverse_show(): no column named %s or %s", x, y), call. = FALSE)
    }
    # Accept decimal commas, which is what a European or Indonesian export
    # produces, and drop rows whose coordinates will not parse rather than
    # letting sf fail on the whole table.
    to_num <- function(v) {
      if (is.numeric(v)) return(v)
      suppressWarnings(as.numeric(gsub(",", ".", trimws(as.character(v)))))
    }
    data[[x]] <- to_num(data[[x]])
    data[[y]] <- to_num(data[[y]])
    bad <- is.na(data[[x]]) | is.na(data[[y]])
    if (any(bad)) {
      .geoverse$emit("MESSAGE",
        sprintf("%d of %d rows had unusable coordinates and were dropped",
                sum(bad), nrow(data)))
      data <- data[!bad, , drop = FALSE]
    }
    if (!nrow(data)) stop("geoverse_show(): no rows had usable coordinates", call. = FALSE)
    geo <- sf::st_as_sf(data, coords = c(x, y), crs = crs, remove = FALSE)
  }

  path <- .geoverse$next_path(name)
  sf::st_write(geo, path, layer = name, driver = "GPKG",
               delete_dsn = TRUE, quiet = TRUE)
  .geoverse$emit("LAYER", path)
  invisible(path)
}

#' Zoom the map to an extent in the project CRS.
geoverse_zoom <- function(xmin, ymin, xmax, ymax) {
  .geoverse$emit("ZOOM", paste(xmin, ymin, xmax, ymax))
}

#' Read a CSV and show it in one step.
geoverse_read_csv <- function(path, ...) {
  sep <- if (grepl(";", readLines(path, n = 1), fixed = TRUE)) ";" else ","
  dec <- if (sep == ";") "," else "."
  df <- utils::read.csv(path, sep = sep, dec = dec,
                        stringsAsFactors = FALSE, check.names = FALSE)
  geoverse_show(df, name = tools::file_path_sans_ext(basename(path)), ...)
  invisible(df)
}

# Open a project layer using its name in layer_paths.
geoverse_load <- function(name) {
  path <- layer_paths[[name]]
  if (is.null(path)) stop("No project layer named: ", name)
  if (layer_kinds[[name]] == "vector") {
    if (!requireNamespace("sf", quietly = TRUE)) stop("Install sf to read vectors: install.packages('sf')")
    return(sf::st_read(path, layer = layer_names[[name]], quiet = TRUE))
  }
  if (!requireNamespace("terra", quietly = TRUE)) stop("Install terra to read rasters: install.packages('terra')")
  terra::rast(path)
}
