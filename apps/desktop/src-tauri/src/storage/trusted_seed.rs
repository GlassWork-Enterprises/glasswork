/// Seed list of domains we trust by default for Workroom research and tool
/// calls when "trusted-only" mode is on. Government statistical agencies and
/// reputable research bodies. Users can edit this list (add new entries,
/// remove or hide defaults via storage) once the app is running.
pub struct SeedSource {
    pub domain: &'static str,
    pub label: &'static str,
}

pub const DEFAULT_TRUSTED_SOURCES: &[SeedSource] = &[
    // U.S. economic & labor statistics
    SeedSource {
        domain: "bls.gov",
        label: "U.S. Bureau of Labor Statistics",
    },
    SeedSource {
        domain: "bea.gov",
        label: "U.S. Bureau of Economic Analysis",
    },
    SeedSource {
        domain: "census.gov",
        label: "U.S. Census Bureau",
    },
    SeedSource {
        domain: "stlouisfed.org",
        label: "FRED — St. Louis Fed Economic Data",
    },
    SeedSource {
        domain: "federalreserve.gov",
        label: "U.S. Federal Reserve Board",
    },
    SeedSource {
        domain: "treasury.gov",
        label: "U.S. Department of the Treasury",
    },
    SeedSource {
        domain: "sec.gov",
        label: "U.S. SEC (EDGAR)",
    },
    SeedSource {
        domain: "irs.gov",
        label: "U.S. Internal Revenue Service",
    },
    SeedSource {
        domain: "gao.gov",
        label: "U.S. Government Accountability Office",
    },
    SeedSource {
        domain: "cbo.gov",
        label: "U.S. Congressional Budget Office",
    },
    SeedSource {
        domain: "govinfo.gov",
        label: "U.S. GovInfo (federal documents)",
    },
    // U.S. health & science
    SeedSource {
        domain: "nih.gov",
        label: "U.S. National Institutes of Health",
    },
    SeedSource {
        domain: "cdc.gov",
        label: "U.S. Centers for Disease Control",
    },
    SeedSource {
        domain: "fda.gov",
        label: "U.S. Food and Drug Administration",
    },
    SeedSource {
        domain: "nasa.gov",
        label: "NASA",
    },
    SeedSource {
        domain: "noaa.gov",
        label: "NOAA",
    },
    SeedSource {
        domain: "usgs.gov",
        label: "U.S. Geological Survey",
    },
    SeedSource {
        domain: "uspto.gov",
        label: "U.S. Patent and Trademark Office",
    },
    // International economic & statistical
    SeedSource {
        domain: "oecd.org",
        label: "OECD",
    },
    SeedSource {
        domain: "imf.org",
        label: "International Monetary Fund",
    },
    SeedSource {
        domain: "worldbank.org",
        label: "World Bank",
    },
    SeedSource {
        domain: "ec.europa.eu",
        label: "European Commission / Eurostat",
    },
    SeedSource {
        domain: "ons.gov.uk",
        label: "UK Office for National Statistics",
    },
    SeedSource {
        domain: "statcan.gc.ca",
        label: "Statistics Canada",
    },
    SeedSource {
        domain: "abs.gov.au",
        label: "Australian Bureau of Statistics",
    },
    SeedSource {
        domain: "stats.govt.nz",
        label: "Stats NZ",
    },
    SeedSource {
        domain: "who.int",
        label: "World Health Organization",
    },
    // Reputable research aggregators
    SeedSource {
        domain: "ourworldindata.org",
        label: "Our World in Data",
    },
    SeedSource {
        domain: "pewresearch.org",
        label: "Pew Research Center",
    },
];
